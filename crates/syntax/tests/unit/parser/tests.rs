use super::*;

fn nodes_of_kind(source: &crate::SourceFile, kind: SyntaxKind) -> Vec<NodeId> {
    (0..source.arena.len() as u32)
        .map(NodeId::new)
        .filter(|&id| source.arena.node(id).kind == kind)
        .collect()
}

#[test]
fn source_name_ranges_keep_speculative_and_warm_identifier_payloads() {
    fn parse_names() -> Vec<(SyntaxKind, u32, u32, tsc_types::EscapedName)> {
        let text =
            r"πname \u03c0name #privateπ __hidden πname long_name_with_π long_name_with_\u03c0";
        let mut parser = Parser::new("a.ts".into(), text, LanguageVariant::Standard, false);
        parser.next_token();
        let accepted = parser.try_parse(|parser| {
            parser.parse_identifier();
            false
        });
        assert!(!accepted);
        while parser.token() != SyntaxKind::EndOfFileToken {
            if parser.token() == SyntaxKind::PrivateIdentifier {
                parser.parse_private_identifier();
            } else {
                parser.parse_identifier();
            }
        }
        assert!(parser.parse_diagnostics.is_empty());
        parser
            .arena
            .nodes()
            .iter()
            .map(|node| {
                let name = match node.data() {
                    NodeData::Identifier(data) => data.escaped_text,
                    NodeData::PrivateIdentifier(data) => data.escaped_text,
                    data => panic!("unexpected identifier payload {data:?}"),
                };
                (node.kind, node.pos, node.end, name)
            })
            .collect()
    }
    let first = parse_names();
    let spellings: Vec<_> = first.iter().map(|row| row.3.as_str().unwrap()).collect();
    assert_eq!(
        spellings,
        [
            "πname",
            "πname",
            "πname",
            "#privateπ",
            "___hidden",
            "πname",
            "long_name_with_π",
            "long_name_with_π"
        ]
    );
    assert_eq!(first[0], first[1]);
    assert_eq!(first[3].0, SyntaxKind::PrivateIdentifier);
    assert_eq!(first, parse_names());
}

#[test]
fn function_free_statement_lists_track_direct_children() {
    let mut source =
        parse_ts("namespace N { let a; } { function f() {} } const g = function() {};");
    let root = source.arena.node(source.root).statements_field().unwrap();
    let module = nodes_of_kind(&source, SyntaxKind::ModuleBlock)[0];
    let module = source.arena.node(module).statements_field().unwrap();
    let mixed = nodes_of_kind(&source, SyntaxKind::Block)
        .into_iter()
        .filter_map(|node| source.arena.node(node).statements_field())
        .find(|&list| !source.arena.node_array(list).nodes.is_empty())
        .unwrap();
    assert!(source.arena.is_known_function_free_statement_list(root));
    assert!(source.arena.is_known_function_free_statement_list(module));
    assert!(!source.arena.is_known_function_free_statement_list(mixed));

    let synthetic = source.arena.alloc_synthetic_array(&[]);
    assert!(!source
        .arena
        .is_known_function_free_statement_list(synthetic));
    let _ = source.arena.nodes_mut();
    assert!(!source.arena.is_known_function_free_statement_list(root));
}

#[test]
fn function_free_statement_lists_follow_payloads_kinds_and_image_restore() {
    let mut source = crate::parse_source_file(
        "lib.test.d.ts",
        "declare namespace A { interface I {} } declare namespace B { function f(): void; }",
        ParseOptions::default(),
        None,
    );
    let blocks = nodes_of_kind(&source, SyntaxKind::ModuleBlock);
    let [first, second] = blocks[..] else {
        panic!("two namespace bodies")
    };
    let pure = source.arena.node(first).statements_field().unwrap();
    let mixed = source.arena.node(second).statements_field().unwrap();
    assert!(source.arena.is_known_function_free_statement_list(pure));
    assert!(!source.arena.is_known_function_free_statement_list(mixed));

    let image = crate::arena::library_image::SyntaxImage::capture(&source).unwrap();
    let restored = image.restore().unwrap();
    assert!(!restored.arena.is_known_function_free_statement_list(pure));
    assert_eq!(
        image,
        crate::arena::library_image::SyntaxImage::capture(&restored).unwrap()
    );

    let replacement = source.arena.node(second).data();
    source.arena.set_data(first, replacement);
    let list = source.arena.node(first).statements_field().unwrap();
    assert_eq!(list, mixed);
    assert!(!source.arena.is_known_function_free_statement_list(list));

    let mut cloned = source.clone();
    let statement = cloned.arena.node_array(pure).nodes[0];
    cloned.arena.reshape(
        statement,
        SyntaxKind::FunctionDeclaration,
        NodeData::missing(SyntaxKind::FunctionDeclaration),
    );
    assert!(!cloned.arena.is_known_function_free_statement_list(pure));
    assert!(source.arena.is_known_function_free_statement_list(pure));

    // A mutable marker is still a Boolean field, including on a cloned record.
    let mut record = source.arena.node_arrays()[pure.index() as usize].clone();
    record.is_missing_list = true;
    assert!(record.is_missing_list);
    assert!(!source.arena.node_array(pure).is_missing_list);
}

#[test]
fn amd_pragmas_are_source_owned_and_duplicate_module_names_report_exactly() {
    let source = parse_ts(concat!(
        "/// <amd-module name=\"first\" />\n",
        "/// <amd-dependency path=\"dep-a\" />\n",
        "/// <amd-dependency name=\"alias\" path=\"dep-b\" />\n",
        "/// <amd-module name=\"second\" />\n",
        "export {};\n",
    ));

    assert_eq!(
        source.module_name.as_ref().and_then(|name| name.as_str()),
        Some("second")
    );
    assert_eq!(
        source.amd_dependencies,
        [
            crate::AmdDependency {
                path: "dep-a".into(),
                name: None,
            },
            crate::AmdDependency {
                path: "dep-b".into(),
                name: Some("alias".to_owned()),
            },
        ]
    );
    assert_eq!(
        source
            .parse_diagnostics
            .iter()
            .map(tsc_diagnostics::Diagnostic::code)
            .collect::<Vec<_>>(),
        [2458]
    );

    let missing_required_attributes = parse_ts(concat!(
        "/// <amd-module />\n",
        "/// <amd-dependency name=\"alias\" />\n",
        "export {};\n",
    ));
    assert_eq!(missing_required_attributes.module_name, None);
    assert!(missing_required_attributes.amd_dependencies.is_empty());
}

#[test]
fn numeric_literals_retain_the_scanner_flags_used_by_the_printer() {
    let source = parse_ts("0x10; 1e2; 1;");
    let literals = nodes_of_kind(&source, SyntaxKind::NumericLiteral);
    assert_eq!(
        literals
            .iter()
            .map(|&literal| {
                let node = source.arena.node(literal);
                let NodeData::NumericLiteral(data) = node.data() else {
                    unreachable!()
                };
                (
                    source.arena.text_str(data.text).unwrap(),
                    node.numeric_literal_flags(),
                )
            })
            .collect::<Vec<_>>(),
        [("16", 64), ("100", 16), ("1", 0)]
    );
}

#[test]
fn literal_and_block_nodes_retain_the_printer_multiline_bit() {
    let source =
        parse_ts("const a = [\n1]; const b = [1]; const c = {\na: 1}; function f() {\nreturn;}");
    assert_eq!(
        nodes_of_kind(&source, SyntaxKind::ArrayLiteralExpression)
            .into_iter()
            .map(|node| source.arena.node(node).multi_line())
            .collect::<Vec<_>>(),
        [Some(true), Some(false)]
    );
    assert_eq!(
        nodes_of_kind(&source, SyntaxKind::ObjectLiteralExpression)
            .into_iter()
            .map(|node| source.arena.node(node).multi_line())
            .collect::<Vec<_>>(),
        [Some(true)]
    );
    assert_eq!(
        nodes_of_kind(&source, SyntaxKind::Block)
            .into_iter()
            .map(|node| source.arena.node(node).multi_line())
            .collect::<Vec<_>>(),
        [Some(true)]
    );
}

#[test]
fn throw_line_break_recovery_ends_at_the_keyword_boundary() {
    let source = parse_ts("throw\na;");
    let NodeData::SourceFile(root) = &source.arena.node(source.root).data() else {
        unreachable!()
    };
    let statements = source
        .arena
        .node_array(root.statements.expect("source statements"));
    assert_eq!(statements.nodes.len(), 2);

    let throw_statement = source.arena.node(statements.nodes[0]);
    let NodeData::ThrowStatement(throw_data) = &throw_statement.data() else {
        unreachable!()
    };
    let expression = source
        .arena
        .node(throw_data.expression.expect("throw recovery expression"));
    let NodeData::Identifier(identifier) = &expression.data() else {
        unreachable!()
    };
    assert!(identifier.text().is_empty());
    assert_eq!((expression.pos, expression.end), (5, 5));
    assert_eq!((throw_statement.pos, throw_statement.end), (0, 5));

    let following_statement = source.arena.node(statements.nodes[1]);
    assert_eq!((following_statement.pos, following_statement.end), (5, 8));
    assert!(source.parse_diagnostics.is_empty());
}

#[test]
fn regex_flags_and_names_take_esnext_identifier_parts_like_tsgo() {
    // tsgo's scanner has only the ESNext identifier tables: `ࢡ` (U+08A1,
    // ID_Start since Unicode 7) is a regex flag and a property name. tsgo
    // reports the flag later, in the checker (TS1499), and nothing at parse.
    let source = parse_ts("/a/\u{08a1}; foo.\u{08a1};");
    let regex = nodes_of_kind(&source, SyntaxKind::RegularExpressionLiteral)[0];
    let NodeData::RegularExpressionLiteral(data) = &source.arena.node(regex).data() else {
        unreachable!()
    };
    assert_eq!(source.arena.text_str(data.text), Some("/a/\u{08a1}"));
    assert_eq!(source.arena.node(regex).end, "/a/\u{08a1}".len() as u32);
    assert!(nodes_of_kind(&source, SyntaxKind::Identifier)
        .into_iter()
        .any(|node| source
            .arena
            .node(node)
            .data()
            .as_identifier()
            .is_some_and(|data| data.text() == "\u{08a1}")));
    assert!(is_identifier_text("\u{08a1}"));
    assert!(source.parse_diagnostics.is_empty());
}

#[test]
fn regex_literal_stores_only_true_unterminated_state() {
    let terminated = parse_ts("/a/;");
    let unterminated = parse_ts("/a");
    let terminated_regex = nodes_of_kind(&terminated, SyntaxKind::RegularExpressionLiteral)[0];
    let unterminated_regex = nodes_of_kind(&unterminated, SyntaxKind::RegularExpressionLiteral)[0];
    assert!(terminated
        .arena
        .node(terminated_regex)
        .data()
        .as_regular_expression_literal()
        .is_some());
    assert!(unterminated
        .arena
        .node(unterminated_regex)
        .data()
        .as_regular_expression_literal()
        .is_some());

    assert_eq!(
        terminated.arena.node(terminated_regex).is_unterminated(),
        None
    );
    assert_eq!(
        unterminated
            .arena
            .node(unterminated_regex)
            .is_unterminated(),
        Some(true)
    );
    assert_eq!(
        unterminated.parse_diagnostics[0].code(),
        gen::Unterminated_regular_expression_literal.code
    );
}

/// tsgo parseImportAttributes / parseImportType (TypeScript 7.1): the
/// `assert` form of import attributes is a parse error at the keyword,
/// on an import declaration and inside an import type's `{ assert: … }`
/// (tsc 6.0 reported it from the checker). Rows probed with tsc-19dadef8.
#[test]
fn import_assertions_report_2880_at_the_keyword() {
    let text = "import x from \"./m\" assert { type: \"json\" };\n\
                type A = import(\"./m\", { assert: { type: \"json\" } }).q;\n";
    let source = parse_source_file("a.ts".into(), text.into(), ParseOptions::default(), None);
    let rows: Vec<(u32, Option<u32>, Option<u32>)> = source
        .parse_diagnostics
        .iter()
        .map(|diagnostic| (diagnostic.code(), diagnostic.start, diagnostic.length))
        .collect();
    assert_eq!(
        rows,
        [(2880, Some(20), Some(6)), (2880, Some(70), Some(6))],
        "{:?}",
        source.parse_diagnostics
    );
}

/// tsc parseHeritageClause (34277): the clause token is stored on
/// the node (createHeritageClause 24106), extends vs implements.
#[test]
fn heritage_clause_stores_its_token() {
    let source = parse_source_file(
        "a.ts".into(),
        "class A extends B implements I {}\n".to_owned(),
        ParseOptions::default(),
        None,
    );
    let tokens: Vec<SyntaxKind> = nodes_of_kind(&source, SyntaxKind::HeritageClause)
        .into_iter()
        .map(|id| match source.arena.node(id).data() {
            NodeData::HeritageClause(data) => data.token,
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(
        tokens,
        vec![SyntaxKind::ExtendsKeyword, SyntaxKind::ImplementsKeyword]
    );
}

/// tsc createImportClause (23491): phaseModifier is the storage,
/// isTypeOnly is derived (true exactly for the TypeKeyword phase);
/// `import defer` is a value import with the DeferKeyword phase.
#[test]
fn import_clause_stores_phase_modifier_and_derives_is_type_only() {
    let source = parse_source_file(
        "a.ts".into(),
        "import type { A } from \"m\";\n\
         import defer * as ns from \"n\";\n\
         import x from \"o\";\n"
            .to_owned(),
        ParseOptions::default(),
        None,
    );
    let clauses: Vec<(Option<SyntaxKind>, bool)> = nodes_of_kind(&source, SyntaxKind::ImportClause)
        .into_iter()
        .map(|id| match source.arena.node(id).data() {
            NodeData::ImportClause(data) => (data.phase_modifier, data.is_type_only),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(
        clauses,
        vec![
            (Some(SyntaxKind::TypeKeyword), true),
            (Some(SyntaxKind::DeferKeyword), false),
            (None, false),
        ]
    );
}

/// tsgo `ModifierList.ModifierFlags`: an array keeps the flags of its
/// modifiers and decorators from its allocation.
#[test]
fn arrays_keep_the_modifier_flags_of_their_elements() {
    use tsc_types::ModifierFlags;
    let source = parse_ts(concat!(
        "@dec export default abstract class C<in out T, const U> {\n",
        "    public static readonly a = 1;\n",
        "    protected override accessor b = 2;\n",
        "    private async m() {}\n",
        "    constructor(private readonly p: number) {}\n",
        "}\n",
        "export declare const enum E { A }\n",
        "const f = async () => {};\n",
    ));
    let mut seen = ModifierFlags::NONE;
    for index in 0..source.arena.node_arrays().len() as u32 {
        let array = source.arena.node_array(crate::NodeArrayId::new(index));
        let mut written = ModifierFlags::NONE;
        for &node in array.nodes {
            written |= crate::utilities::modifier_to_flag(source.arena.node(node).kind);
        }
        assert_eq!(array.modifier_flags, written);
        seen |= written;
    }
    assert_eq!(seen, ModifierFlags::SYNTACTIC_MODIFIERS);
    let modifiers_of = |kind| {
        let node = nodes_of_kind(&source, kind)[0];
        let list = source
            .arena
            .node(node)
            .modifiers_field()
            .expect("modifiers");
        source.arena.node_array(list).modifier_flags
    };
    assert_eq!(
        modifiers_of(SyntaxKind::ClassDeclaration),
        ModifierFlags::DECORATOR
            | ModifierFlags::EXPORT
            | ModifierFlags::DEFAULT
            | ModifierFlags::ABSTRACT
    );
    assert_eq!(
        modifiers_of(SyntaxKind::EnumDeclaration),
        ModifierFlags::EXPORT | ModifierFlags::AMBIENT | ModifierFlags::CONST
    );
    assert_eq!(
        modifiers_of(SyntaxKind::Parameter),
        ModifierFlags::PRIVATE | ModifierFlags::READONLY
    );
}

/// Parents are set as nodes finish (tsgo finishNode): every node of the
/// tree has the parent whose children it is, and the nodes a failed
/// speculation left in the arena (here the parameters of the arrow function
/// `(a, b)` turned out not to be) can have parents among themselves, so the
/// tree's reachability, not `parent`, tells which nodes are in the tree.
#[test]
fn parents_are_set_as_nodes_finish_and_reachability_excludes_discarded_nodes() {
    let source = parse_ts("let x = (a, b) + c;\n");
    let reachable = source.arena.reachable_mask(source.root);
    let base = source.arena.node_base();
    let mut discarded_with_parent = 0;
    for (index, &in_tree) in reachable.iter().enumerate() {
        let id = NodeId::new(base + index as u32);
        let parent = source.arena.node(id).parent;
        if !in_tree {
            discarded_with_parent += usize::from(parent.is_some());
            continue;
        }
        if id == source.root {
            assert_eq!(parent, None);
            continue;
        }
        let parent = parent.expect("a node of the tree has a parent");
        let mut children = Vec::new();
        for_each_child(&source.arena, source.arena.node(parent), |child| {
            children.push(child);
            false
        });
        assert!(children.contains(&id), "{id:?} is a child of its parent");
    }
    assert!(discarded_with_parent > 0);
    assert!(nodes_of_kind(&source, SyntaxKind::Parameter)
        .iter()
        .all(|parameter| !reachable[(parameter.index() - base) as usize]));
}

fn parse_ts(text: &str) -> SourceFile {
    parse_source_file(
        "a.ts".into(),
        text.to_owned(),
        ParseOptions::default(),
        None,
    )
}

fn only_import_clause(
    source: &SourceFile,
) -> (
    crate::nodes::ImportDeclarationData,
    crate::nodes::ImportClauseData,
) {
    let [declaration] = nodes_of_kind(source, SyntaxKind::ImportDeclaration)[..] else {
        panic!("one import declaration");
    };
    let NodeData::ImportDeclaration(declaration) = source.arena.node(declaration).data() else {
        unreachable!()
    };
    let clause = declaration.import_clause.expect("an import clause");
    let NodeData::ImportClause(clause) = source.arena.node(clause).data() else {
        unreachable!()
    };
    (declaration, clause)
}

fn identifier_text(source: &SourceFile, id: NodeId) -> String {
    match source.arena.node(id).data() {
        NodeData::Identifier(data) => data.escaped_text.to_string(),
        _ => panic!("an identifier"),
    }
}

/// tsgo TestParseStaticSourcePhaseImport (parser_test.go, #63915): the
/// phase is read from the token's source text, so an escaped `source` or
/// `defer` is an ordinary default binding.
#[test]
fn static_source_phase_imports_follow_tsgo() {
    for (text, phase, binding, has_attributes) in [
        (
            "import source a from \"./a.wasm\";",
            Some(SyntaxKind::SourceKeyword),
            "a",
            false,
        ),
        (
            "import source a from \"./a.wasm\" with { type: \"webassembly\" };",
            Some(SyntaxKind::SourceKeyword),
            "a",
            true,
        ),
        (
            "import source from from \"./module.js\";",
            Some(SyntaxKind::SourceKeyword),
            "from",
            false,
        ),
        ("import source from \"./module.js\";", None, "source", false),
        (
            "import source, { value } from \"./module.js\";",
            None,
            "source",
            false,
        ),
        (
            "import s\\u006furce from \"./module.js\";",
            None,
            "source",
            false,
        ),
        (
            "import d\\u0065fer from \"./module.js\";",
            None,
            "defer",
            false,
        ),
    ] {
        let source = parse_ts(text);
        assert!(source.parse_diagnostics.is_empty(), "{text}");
        let (declaration, clause) = only_import_clause(&source);
        assert_eq!(clause.phase_modifier, phase, "{text}");
        assert_eq!(
            identifier_text(&source, clause.name.expect(text)),
            binding,
            "{text}"
        );
        assert_eq!(declaration.attributes.is_some(), has_attributes, "{text}");
    }
}

/// tsgo TestParseSourceAsImportEqualsBinding.
#[test]
fn source_is_an_import_equals_binding_before_equals() {
    let source = parse_ts("import source = require(\"./module.js\");");
    assert!(source.parse_diagnostics.is_empty());
    let [declaration] = nodes_of_kind(&source, SyntaxKind::ImportEqualsDeclaration)[..] else {
        panic!("one import-equals declaration");
    };
    let NodeData::ImportEqualsDeclaration(declaration) = &source.arena.node(declaration).data()
    else {
        unreachable!()
    };
    assert_eq!(
        identifier_text(&source, declaration.name.expect("a name")),
        "source"
    );
}

/// tsgo TestParseInvalidStaticSourcePhaseImports, and #64640's deferred
/// import without bindings: the clause keeps its phase for the checker's
/// grammar errors.
#[test]
fn invalid_phase_imports_keep_their_clause() {
    for (text, phase, has_name, has_named_bindings) in [
        (
            "import source \"./a.js\";",
            SyntaxKind::SourceKeyword,
            false,
            false,
        ),
        (
            "import source * as a from \"./a.js\";",
            SyntaxKind::SourceKeyword,
            false,
            true,
        ),
        (
            "import source { a } from \"./a.js\";",
            SyntaxKind::SourceKeyword,
            false,
            true,
        ),
        (
            "import source a, { b } from \"./a.js\";",
            SyntaxKind::SourceKeyword,
            true,
            true,
        ),
        (
            "import defer \"./a.js\";",
            SyntaxKind::DeferKeyword,
            false,
            false,
        ),
    ] {
        let source = parse_ts(text);
        assert!(source.parse_diagnostics.is_empty(), "{text}");
        let (_, clause) = only_import_clause(&source);
        assert_eq!(clause.phase_modifier, Some(phase), "{text}");
        assert_eq!(clause.name.is_some(), has_name, "{text}");
        assert_eq!(
            clause.named_bindings.is_some(),
            has_named_bindings,
            "{text}"
        );
    }
}

/// tsgo TestParseDynamicSourcePhaseImport and TestParseEscapedDynamicImportPhase:
/// `import.source(...)` is an import call; an escaped phase name reports
/// TS1260 and stays an import call.
#[test]
fn dynamic_phase_imports_follow_tsgo() {
    for (text, phase, escape_errors) in [
        (
            "import.source(\"./a.wasm\", { with: { type: \"webassembly\" } });",
            "source",
            0,
        ),
        ("import.d\\u0065fer(\"./a.js\");", "defer", 1),
        ("import.s\\u006furce(\"./a.wasm\");", "source", 1),
    ] {
        let source = parse_ts(text);
        let codes: Vec<u32> = source.parse_diagnostics.iter().map(|d| d.code()).collect();
        assert_eq!(codes, vec![1260; escape_errors], "{text}");
        let [call] = nodes_of_kind(&source, SyntaxKind::CallExpression)[..] else {
            panic!("one call");
        };
        assert!(
            crate::utilities::is_import_call(&source.arena, call),
            "{text}"
        );
        let NodeData::CallExpression(call) = &source.arena.node(call).data() else {
            unreachable!()
        };
        let NodeData::MetaProperty(meta) = &source.arena.node(call.expression.unwrap()).data()
        else {
            panic!("a meta-property callee");
        };
        assert_eq!(meta.keyword_token, SyntaxKind::ImportKeyword);
        assert_eq!(
            identifier_text(&source, meta.name.unwrap()),
            phase,
            "{text}"
        );
        let flags = NodeFlags::from_bits(source.arena.node(source.root).flags);
        assert!(
            flags.intersects(NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT),
            "{text}"
        );
        assert!(
            !flags.intersects(NodeFlags::POSSIBLY_CONTAINS_IMPORT_META),
            "{text}"
        );
    }
}

/// tsc getTemplateLiteralRawText (30644): every template fragment
/// stores the raw source slice alongside the cooked text — escapes
/// stay escaped, CRLF stays CRLF.
#[test]
fn template_literals_store_raw_text() {
    let source = parse_source_file(
        "a.ts".into(),
        "const a = `\\n`;\nconst b = `x\r\ny`;\nconst c = `h${1}m${2}t`;\n".to_owned(),
        ParseOptions::default(),
        None,
    );
    let fragments = |kind: SyntaxKind| -> Vec<(JsString, Option<String>)> {
        nodes_of_kind(&source, kind)
            .into_iter()
            .map(|id| match source.arena.node(id).data() {
                NodeData::NoSubstitutionTemplateLiteral(data) => (
                    owned_text(&source, data.text),
                    data.raw_text.map(|raw| owned_str(&source, raw)),
                ),
                NodeData::TemplateHead(data) => (
                    owned_text(&source, data.text),
                    data.raw_text.map(|raw| owned_str(&source, raw)),
                ),
                NodeData::TemplateMiddle(data) => (
                    owned_text(&source, data.text),
                    data.raw_text.map(|raw| owned_str(&source, raw)),
                ),
                NodeData::TemplateTail(data) => (
                    owned_text(&source, data.text),
                    data.raw_text.map(|raw| owned_str(&source, raw)),
                ),
                _ => unreachable!(),
            })
            .collect()
    };
    assert_eq!(
        fragments(SyntaxKind::NoSubstitutionTemplateLiteral),
        vec![
            ("\n".into(), Some("\\n".to_owned())),
            ("x\ny".into(), Some("x\r\ny".to_owned())),
        ]
    );
    assert_eq!(
        fragments(SyntaxKind::TemplateHead),
        vec![("h".into(), Some("h".to_owned()))]
    );
    assert_eq!(
        fragments(SyntaxKind::TemplateMiddle),
        vec![("m".into(), Some("m".to_owned()))]
    );
    assert_eq!(
        fragments(SyntaxKind::TemplateTail),
        vec![("t".into(), Some("t".to_owned()))]
    );
}

/// tsc getTemplateLiteralRawText: an unterminated literal keeps its
/// tail (nothing stripped past the opening delimiter).
#[test]
fn unterminated_template_raw_text_keeps_tail() {
    let source = parse_source_file(
        "a.ts".into(),
        "`ab".to_owned(),
        ParseOptions::default(),
        None,
    );
    let raws: Vec<(JsString, Option<String>)> =
        nodes_of_kind(&source, SyntaxKind::NoSubstitutionTemplateLiteral)
            .into_iter()
            .map(|id| match source.arena.node(id).data() {
                NodeData::NoSubstitutionTemplateLiteral(data) => (
                    owned_text(&source, data.text),
                    data.raw_text.map(|raw| owned_str(&source, raw)),
                ),
                _ => unreachable!(),
            })
            .collect();
    assert_eq!(raws, vec![("ab".into(), Some("ab".to_owned()))]);
}

/// tsc createMetaProperty (23009): keywordToken disambiguates
/// `import.meta` from `new.target` without re-reading source text.
#[test]
fn meta_property_stores_its_keyword_token() {
    let source = parse_source_file(
        "a.ts".into(),
        "const u = import.meta.url;\nfunction f() { return new.target; }\n".to_owned(),
        ParseOptions::default(),
        None,
    );
    let tokens: Vec<SyntaxKind> = nodes_of_kind(&source, SyntaxKind::MetaProperty)
        .into_iter()
        .map(|id| match source.arena.node(id).data() {
            NodeData::MetaProperty(data) => data.keyword_token,
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(
        tokens,
        vec![SyntaxKind::ImportKeyword, SyntaxKind::NewKeyword]
    );
}

/// tsc parseImportType (31291): isTypeOf records the leading
/// `typeof` (createImportTypeNode 22332).
#[test]
fn import_type_stores_is_type_of() {
    let source = parse_source_file(
        "a.ts".into(),
        "type T = typeof import(\"m\");\ntype U = import(\"m\").X;\n".to_owned(),
        ParseOptions::default(),
        None,
    );
    let flags: Vec<bool> = nodes_of_kind(&source, SyntaxKind::ImportType)
        .into_iter()
        .map(|id| match source.arena.node(id).data() {
            NodeData::ImportType(data) => data.is_type_of,
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(flags, vec![true, false]);
}

/// tsc parseJsxText (32400): the flag is the scanner's
/// JsxTextAllWhiteSpaces verdict — line-break-carrying all-whitespace
/// text only; inline-only whitespace stays a semantic child.
#[test]
fn jsx_text_stores_contains_only_trivia_white_spaces() {
    let source = parse_source_file(
        "a.tsx".into(),
        "const x = <div>\n  <span> hi </span>\n</div>;\n".to_owned(),
        ParseOptions {
            script_kind: crate::ScriptKind::Tsx,
            ..ParseOptions::default()
        },
        None,
    );
    let flags: Vec<(String, bool)> = nodes_of_kind(&source, SyntaxKind::JsxText)
        .into_iter()
        .map(|id| match source.arena.node(id).data() {
            NodeData::JsxText(data) => (
                owned_str(&source, data.text),
                data.contains_only_trivia_white_spaces,
            ),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(
        flags,
        vec![
            ("\n  ".to_owned(), true),
            (" hi ".to_owned(), false),
            ("\n".to_owned(), true),
        ]
    );
}

/// tsc isDeclarationFileName (36180): the `.d.` probe runs on the
/// BASENAME under both separators — a `.d.` in a directory name
/// must not mark the file ambient (PR #5 review find).
#[test]
fn declaration_file_name_probe_uses_the_basename_on_both_separators() {
    let is_decl = |name: &str| {
        parse_source_file(name.into(), String::new(), ParseOptions::default(), None)
            .is_declaration_file
    };
    assert!(is_decl("a.d.ts"));
    assert!(is_decl("pkg/index.d.cts"));
    assert!(is_decl("pkg/component.d.html.ts"));
    assert!(!is_decl("C:\\types.d.cache\\index.ts"));
    assert!(!is_decl("types.d.cache/index.ts"));
}

/// tsc sourceFlags (29208) reach the SourceFile root via
/// createSourceFile2 (29214): a declaration file's root carries
/// Ambient (the binder's setExportContextFlag reads it), a JS
/// file's root and children carry JavaScriptFile.
#[test]
fn source_flags_stamp_the_source_file_root() {
    let dts = parse_source_file(
        "a.d.ts".into(),
        "declare const x: 0;\n".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(NodeFlags::from_bits(dts.arena.node(dts.root).flags).intersects(NodeFlags::AMBIENT));
    let ts = parse_source_file(
        "a.ts".into(),
        "const x = 1;\n".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert_eq!(ts.arena.node(ts.root).flags, NodeFlags::NONE.bits());

    let js = parse_source_file(
        "a.js".into(),
        "var x = 1;\n".to_owned(),
        ParseOptions {
            script_kind: ScriptKind::Js,
            ..ParseOptions::default()
        },
        None,
    );
    assert!(
        NodeFlags::from_bits(js.arena.node(js.root).flags).intersects(NodeFlags::JAVA_SCRIPT_FILE)
    );
    let statement = (0..js.arena.len() as u32)
        .map(NodeId::new)
        .find(|&id| js.arena.node(id).kind == SyntaxKind::VariableStatement)
        .expect("statement");
    assert!(NodeFlags::from_bits(js.arena.node(statement).flags)
        .intersects(NodeFlags::JAVA_SCRIPT_FILE));
}

/// tsgo marks a module's top-level statement for the Await-context reparse
/// whenever the statement creates an `await` identifier outside the
/// constructs that restore its flag (parser.go:499 parseToplevelStatement,
/// newIdentifier), a name after a dot included, and the reparse creates the
/// statement's identifiers again. tsgo `aa814927 --extendedDiagnostics` on
/// these two files: Identifiers 12 with `a.await`, 9 with `a.b`.
#[test]
fn a_top_level_await_property_name_marks_its_statement_for_the_reparse() {
    let identifiers = |statement: &str| {
        let text = format!(
            "declare const a: {{ await: number; b: number }};\n{statement}\nexport const y = a.b;\n"
        );
        let source = parse_source_file("m.ts".into(), text, ParseOptions::default(), None);
        assert!(source.parse_diagnostics.is_empty(), "{statement}");
        source.identifier_count()
    };
    assert_eq!(identifiers("export const x = a.await;"), 12);
    assert_eq!(identifiers("export const x = a.b;"), 9);
}

#[test]
fn forced_external_module_uses_the_root_indicator_and_reparses_await() {
    let source = parse_source_file(
        "a.mts".into(),
        "await work();\n".to_owned(),
        ParseOptions {
            force_external_module: true,
            ..ParseOptions::default()
        },
        None,
    );
    assert_eq!(source.external_module_indicator, Some(source.root));
    assert!(
        source
            .arena
            .nodes()
            .iter()
            .any(|node| node.kind == SyntaxKind::AwaitExpression),
        "forced modules must take createSourceFile2's top-level-await reparse"
    );
}

#[test]
fn explicit_module_indicator_belongs_to_the_final_statements() {
    for force in [false, true] {
        for initializer in ["plain", "a.await"] {
            let text = format!("export const x = {initializer}; export const later = 1;");
            let source = parse_source_file(
                "m.ts".into(),
                text,
                ParseOptions {
                    force_external_module: force,
                    ..ParseOptions::default()
                },
                None,
            );
            let first = statement_nodes(&source)[0];
            assert_eq!(source.external_module_indicator, Some(first));
            assert!(source.parse_diagnostics.is_empty());
            // The await property marks the first declaration for reparse.
            let declarations = nodes_of_kind(&source, SyntaxKind::VariableStatement);
            assert_eq!(
                declarations.len(),
                if initializer == "a.await" { 3 } else { 2 }
            );
        }
    }
}

#[test]
fn automatic_jsx_module_detection_uses_the_jsx_tag() {
    let source = parse_source_file(
        "a.tsx".into(),
        "const element = <div />;\n".to_owned(),
        ParseOptions {
            script_kind: ScriptKind::Tsx,
            detect_external_module_from_jsx: true,
            ..ParseOptions::default()
        },
        None,
    );
    let indicator = source
        .external_module_indicator
        .expect("React JSX tags make the file a module in Auto mode");
    assert_eq!(
        source.arena.node(indicator).kind,
        SyntaxKind::JsxSelfClosingElement
    );
}

/// tsc accumulates sourceFlags during the parse and they reach the
/// root: dynamic import (parseLeftHandSideExpressionOrHigher 32285,
/// parseImportType 31292), import.meta (32296), and `import.defer`
/// only when immediately called (32291-32294).
#[test]
fn dynamic_import_and_import_meta_reach_root_source_flags() {
    let root_flags = |text: &str| {
        let file = parse_source_file(
            "a.ts".into(),
            text.to_owned(),
            ParseOptions::default(),
            None,
        );
        NodeFlags::from_bits(file.arena.node(file.root).flags)
    };
    let either =
        NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT | NodeFlags::POSSIBLY_CONTAINS_IMPORT_META;

    assert!(!root_flags("const x = 1;\n").intersects(either));

    let dynamic = root_flags("const p = import(\"m\");\n");
    assert!(dynamic.intersects(NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT));
    assert!(!dynamic.intersects(NodeFlags::POSSIBLY_CONTAINS_IMPORT_META));

    let import_type = root_flags("type T = import(\"m\").X;\n");
    assert!(import_type.intersects(NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT));
    assert!(!import_type.intersects(NodeFlags::POSSIBLY_CONTAINS_IMPORT_META));

    let meta = root_flags("const u = import.meta.url;\n");
    assert!(meta.intersects(NodeFlags::POSSIBLY_CONTAINS_IMPORT_META));
    assert!(!meta.intersects(NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT));

    let defer_call = root_flags("const p = import.defer(\"m\");\n");
    assert!(defer_call.intersects(NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT));
    assert!(!defer_call.intersects(NodeFlags::POSSIBLY_CONTAINS_IMPORT_META));

    // Bare `import.defer` (not called) sets neither flag.
    assert!(!root_flags("const d = import.defer;\n").intersects(either));
}

#[test]
fn module_indicators_preserve_import_meta_order_and_top_level_precedence() {
    for mode in [
        JSDocParsingMode::ParseAll,
        JSDocParsingMode::ParseForTypeErrors,
    ] {
        for (text, expected) in [
            ("function f() { return new.target; }", None),
            ("const p = import('m'); const s = 'import.meta';", None),
            (
                "const d = import.defer; const s = import.source('m');",
                None,
            ),
            (
                "function f() { return import.meta; } const later = import.meta;",
                Some(SyntaxKind::MetaProperty),
            ),
            (
                "function f() { return import.meta; } export const value = 1;",
                Some(SyntaxKind::VariableStatement),
            ),
        ] {
            let source = parse_source_file(
                "a.ts".into(),
                text.to_owned(),
                ParseOptions {
                    js_doc_parsing_mode: mode,
                    ..ParseOptions::default()
                },
                None,
            );
            assert!(source.parse_diagnostics.is_empty(), "{text}");
            let indicator = source.external_module_indicator;
            assert_eq!(
                indicator.map(|id| source.arena.node(id).kind),
                expected,
                "{text}"
            );
            if expected == Some(SyntaxKind::MetaProperty) {
                let node = source.arena.node(indicator.unwrap());
                assert_eq!(
                    source.text()[node.pos as usize..node.end as usize].trim(),
                    "import.meta"
                );
                assert!((node.end as usize) < text.find("const later").unwrap());
            }
        }
    }
}

#[test]
fn payload_finishing_matches_allocated_node_finishing() {
    for context in [
        NodeFlags::NONE,
        NodeFlags::JSON_FILE,
        NodeFlags::JS_DOC,
        NodeFlags::AWAIT_CONTEXT | NodeFlags::AMBIENT,
    ] {
        for flags in [
            NodeFlags::NONE,
            NodeFlags::JS_DOC,
            NodeFlags::THIS_NODE_HAS_ERROR,
        ] {
            for pending_error in [false, true] {
                for has_jsdoc in [false, true] {
                    let make_parser = || {
                        let mut parser = Parser::new(
                            "finish.ts".into(),
                            "                    ",
                            LanguageVariant::Standard,
                            false,
                        );
                        parser.context_flags = context;
                        parser.has_jsdoc_comments = has_jsdoc;
                        parser.jsdoc_positions.insert(4);
                        parser
                            .arena
                            .alloc_token(SyntaxKind::AnyKeyword, 1, 3, NodeFlags::NONE);
                        parser
                    };
                    let mut actual = make_parser();
                    let mut reference = make_parser();
                    for data in [
                        NodeData::Identifier(IdentifierData {
                            escaped_text: tsc_types::EscapedName::escape("name".into()),
                        }),
                        NodeData::VariableStatement(VariableStatementData {
                            modifiers: None,
                            declaration_list: Some(NodeId::new(0)),
                        }),
                        NodeData::TypeReference(TypeReferenceData {
                            type_name: Some(NodeId::new(0)),
                            type_arguments: None,
                        }),
                    ] {
                        actual.parse_error_before_next_finished_node = pending_error;
                        reference.parse_error_before_next_finished_node = pending_error;
                        let id = actual.alloc_and_finish(data, 4, 12, flags);
                        let reference_id = reference.arena.alloc_node(data, 4, 12, flags);
                        reference.finish_node_at(reference_id, 4, 12);
                        assert_eq!(id, reference_id);
                        assert_finished_headers_match(&actual, &reference, id);
                        assert_eq!(
                            actual.arena.node(NodeId::new(0)).parent,
                            reference.arena.node(NodeId::new(0)).parent
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn identifier_finishing_observes_errors_from_the_following_scan() {
    for (text, private) in [
        (r"name \u{zz}", false),
        (r"#name \u{zz}", true),
        ("name /** @see doc */ next", false),
    ] {
        let make_parser = || Parser::new("scan.ts".into(), text, LanguageVariant::Standard, false);
        let mut actual = make_parser();
        let mut reference = make_parser();
        actual.next_token();
        reference.next_token();
        let pos = reference.node_pos();
        let end = reference.scanner.pos();
        let escaped_text = reference.current_token_name();
        let data = if private {
            NodeData::PrivateIdentifier(PrivateIdentifierData { escaped_text })
        } else {
            NodeData::Identifier(IdentifierData { escaped_text })
        };
        let reference_id = reference.arena.alloc_node(data, pos, end, NodeFlags::NONE);
        reference.next_token_without_check();
        reference.finish_node_at(reference_id, pos, end);
        let id = if private {
            actual.parse_private_identifier()
        } else {
            actual.parse_identifier()
        };
        assert_eq!(id, reference_id);
        assert_finished_headers_match(&actual, &reference, id);
        let diagnostics = |parser: &Parser<'_>| {
            parser
                .parse_diagnostics
                .iter()
                .map(|d| (d.code(), d.start, d.length, d.message_text().to_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(diagnostics(&actual), diagnostics(&reference));
        assert_eq!(actual.token(), reference.token());
        if text.contains("zz") {
            assert!(!actual.parse_diagnostics.is_empty());
            assert!(NodeFlags::from_bits(actual.arena.node(id).flags)
                .contains(NodeFlags::THIS_NODE_HAS_ERROR));
        }
    }
}

fn assert_finished_headers_match(actual: &Parser<'_>, reference: &Parser<'_>, id: NodeId) {
    let node = actual.arena.node(id);
    let expected = reference.arena.node(id);
    assert_eq!(
        (node.kind, node.pos, node.end, node.flags, node.parent),
        (
            expected.kind,
            expected.pos,
            expected.end,
            expected.flags,
            expected.parent
        )
    );
    assert_eq!(node.data(), expected.data());
    assert_eq!(actual.error_nodes, reference.error_nodes);
    assert_eq!(actual.jsdoc_candidates, reference.jsdoc_candidates);
    assert_eq!(
        actual.parse_error_before_next_finished_node,
        reference.parse_error_before_next_finished_node
    );
}

/// tsc speculationHelper (29538) restores the token, the
/// diagnostics length, and (assert-unchanged) contextFlags —
/// never sourceFlags — and parseImportType (31292) sets
/// PossiblyContainsDynamicImport before consuming a token: an
/// import type parsed inside a speculation leaks the bit even
/// when the speculation rewinds.
#[test]
fn speculation_rewind_keeps_accumulated_source_flags() {
    let text = "import(\"m\")";

    // lookAhead rewinds unconditionally.
    let mut parser = Parser::new("a.ts".into(), text, LanguageVariant::Standard, false);
    parser.next_token();
    parser.look_ahead(|parser| parser.parse_import_type());
    assert_eq!(parser.token(), SyntaxKind::ImportKeyword);
    assert!(parser
        .source_flags
        .intersects(NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT));

    // tryParse rewinds on a falsy result (the
    // tryParseConstraintOfInferType shape: parse, then give the
    // parse up).
    let mut parser = Parser::new("a.ts".into(), text, LanguageVariant::Standard, false);
    parser.next_token();
    let rewound = parser.try_parse(|parser| {
        parser.parse_import_type();
        Option::<NodeId>::None
    });
    assert_eq!(rewound, None);
    assert_eq!(parser.token(), SyntaxKind::ImportKeyword);
    assert!(parser
        .source_flags
        .intersects(NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT));
}

fn parse_tsx(text: &str) -> SourceFile {
    parse_source_file(
        "a.tsx".into(),
        text.to_owned(),
        ParseOptions {
            script_kind: ScriptKind::Tsx,
            ..ParseOptions::default()
        },
        None,
    )
}

fn first_initializer(source: &SourceFile) -> NodeId {
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    let statement = source
        .arena
        .node(statements.nodes[0])
        .data()
        .as_variable_statement()
        .expect("variable statement");
    let list = source
        .arena
        .node(statement.declaration_list.expect("declaration list"))
        .data()
        .as_variable_declaration_list()
        .expect("declaration list data")
        .declarations
        .expect("declarations");
    let declaration = source
        .arena
        .node(source.arena.node_array(list).nodes[0])
        .data()
        .as_variable_declaration()
        .expect("variable declaration");
    declaration.initializer.expect("initializer")
}

fn diagnostic_pins(source: &SourceFile) -> Vec<(u32, Option<u32>, Option<u32>)> {
    source
        .parse_diagnostics
        .iter()
        .map(|diagnostic| (diagnostic.code(), diagnostic.start, diagnostic.length))
        .collect()
}

#[test]
fn jsx_element_attributes_and_children_oracle_pins() {
    let source = parse_tsx("const a = <div className=\"x\" {...props}>hello{world}</div>;");
    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );

    let element = source
        .arena
        .node(first_initializer(&source))
        .data()
        .as_jsx_element()
        .expect("jsx element");
    let opening = source
        .arena
        .node(element.opening_element.expect("opening"))
        .data()
        .as_jsx_opening_element()
        .expect("opening element");
    let attributes = source
        .arena
        .node(opening.attributes.expect("attributes"))
        .data()
        .as_jsx_attributes()
        .expect("attributes data")
        .properties
        .expect("properties");
    let attribute_kinds: Vec<_> = source
        .arena
        .node_array(attributes)
        .nodes
        .iter()
        .map(|id| source.arena.node(*id).kind)
        .collect();
    assert_eq!(
        attribute_kinds,
        [SyntaxKind::JsxAttribute, SyntaxKind::JsxSpreadAttribute]
    );

    let child_kinds: Vec<_> = source
        .arena
        .node_array(element.children.expect("children"))
        .nodes
        .iter()
        .map(|id| source.arena.node(*id).kind)
        .collect();
    assert_eq!(
        child_kinds,
        [SyntaxKind::JsxText, SyntaxKind::JsxExpression]
    );
}

#[test]
fn jsx_fragment_oracle_pins() {
    let source = parse_tsx("const b = <>text{1}<br/></>;");
    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );

    let fragment = source
        .arena
        .node(first_initializer(&source))
        .data()
        .as_jsx_fragment()
        .expect("jsx fragment");
    assert_eq!(
        source
            .arena
            .node(fragment.opening_fragment.expect("opening fragment"))
            .kind,
        SyntaxKind::JsxOpeningFragment
    );
    assert_eq!(
        source
            .arena
            .node(fragment.closing_fragment.expect("closing fragment"))
            .kind,
        SyntaxKind::JsxClosingFragment
    );
    let child_kinds: Vec<_> = source
        .arena
        .node_array(fragment.children.expect("children"))
        .nodes
        .iter()
        .map(|id| source.arena.node(*id).kind)
        .collect();
    assert_eq!(
        child_kinds,
        [
            SyntaxKind::JsxText,
            SyntaxKind::JsxExpression,
            SyntaxKind::JsxSelfClosingElement
        ]
    );
}

#[test]
fn jsx_tag_and_attribute_name_shapes() {
    let source = parse_tsx("const c = <Foo.Bar a:b=\"1\" this-prop={2} />;");
    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );

    let element = source
        .arena
        .node(first_initializer(&source))
        .data()
        .as_jsx_self_closing_element()
        .expect("self-closing element");
    assert_eq!(
        source.arena.node(element.tag_name.expect("tag name")).kind,
        SyntaxKind::PropertyAccessExpression
    );
    let attributes = source
        .arena
        .node(element.attributes.expect("attributes"))
        .data()
        .as_jsx_attributes()
        .expect("attributes data")
        .properties
        .expect("properties");
    let attribute_nodes = &source.arena.node_array(attributes).nodes;
    let namespaced = source
        .arena
        .node(attribute_nodes[0])
        .data()
        .as_jsx_attribute()
        .expect("first attribute");
    assert_eq!(
        source.arena.node(namespaced.name.expect("name")).kind,
        SyntaxKind::JsxNamespacedName
    );
    let dashed = source
        .arena
        .node(attribute_nodes[1])
        .data()
        .as_jsx_attribute()
        .expect("second attribute");
    let dashed_name = source
        .arena
        .node(dashed.name.expect("name"))
        .data()
        .as_identifier()
        .expect("identifier name");
    assert_eq!(dashed_name.escaped_text, "this-prop");
}

#[test]
fn jsx_this_tag_name() {
    let source = parse_tsx("function g() { return <this.Component />; }");
    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
}

#[test]
fn jsx_closing_tag_mismatch_oracle_pins() {
    let source = parse_tsx("const d = <div></span>;");
    assert_eq!(diagnostic_pins(&source), [(17002, Some(17), Some(4))]);
}

#[test]
fn jsx_sibling_elements_glued_with_synthetic_comma() {
    let source = parse_tsx("const e = <div/><span/>;");
    assert_eq!(diagnostic_pins(&source), [(2657, Some(10), Some(13))]);
    assert_eq!(
        source.arena.node(first_initializer(&source)).kind,
        SyntaxKind::BinaryExpression
    );
}

#[test]
fn jsx_rebalances_closing_tag_owned_by_outer_element() {
    let source = parse_tsx("const f = <div><b>text</div>;");
    assert_eq!(diagnostic_pins(&source), [(17008, Some(16), Some(1))]);

    let outer = source
        .arena
        .node(first_initializer(&source))
        .data()
        .as_jsx_element()
        .expect("outer element");
    let children = source.arena.node_array(outer.children.expect("children"));
    let inner = source
        .arena
        .node(*children.nodes.last().expect("inner child"))
        .data()
        .as_jsx_element()
        .expect("inner element");
    let synthetic_closing = source
        .arena
        .node(inner.closing_element.expect("synthetic closing"));
    assert_eq!(synthetic_closing.pos, synthetic_closing.end);
}

#[test]
fn jsx_unclosed_element_at_eof_oracle_pins() {
    let source = parse_tsx("const h = <div>");
    assert_eq!(
        diagnostic_pins(&source),
        [(17008, Some(11), Some(3)), (1005, Some(15), Some(0))]
    );
}

#[test]
fn for_of_expression_initializer_stays_an_expression() {
    // tsc: `for (x of a)` initializer is an Identifier, not a
    // VariableDeclarationList (the using-declaration lookahead must not
    // fire on `x of`).
    let source = parse_source_file(
        "a.ts".into(),
        "declare var x: string, a: string[]; for (x of a) { }".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    let for_of = source
        .arena
        .node(statements.nodes[1])
        .data()
        .as_for_of_statement()
        .expect("for-of statement");
    assert_eq!(
        source
            .arena
            .node(for_of.initializer.expect("initializer"))
            .kind,
        SyntaxKind::Identifier
    );
}

#[test]
fn using_with_bracket_is_an_expression_statement() {
    // tsc: `using [a] = null` is element-access assignment, not a using
    // declaration (the lookahead accepts identifiers and `{` only).
    let source = parse_source_file(
        "a.ts".into(),
        "declare var using: any[], a: number; function f() { using [a] = null; }".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    let function = source
        .arena
        .node(statements.nodes[1])
        .data()
        .as_function_declaration()
        .expect("function declaration");
    let body = source
        .arena
        .node(function.body.expect("body"))
        .data()
        .as_block()
        .expect("function body");
    let body_statements = source
        .arena
        .node_array(body.statements.expect("body statements"));
    assert_eq!(
        source.arena.node(body_statements.nodes[0]).kind,
        SyntaxKind::ExpressionStatement
    );
}

#[test]
fn export_before_bare_identifier_reports_declaration_expected() {
    // tsc: `export i` is not a statement start (isStartOfStatement
    // ExportKeyword arm → isStartOfDeclaration false), so the list
    // machinery reports 1128 at `export`, not 1434.
    let source = parse_source_file(
        "a.ts".into(),
        "declare module \"*.foo\" {\n  export i\n".to_owned(),
        ParseOptions::default(),
        None,
    );
    let pins: Vec<(u32, u32, u32)> = source
        .parse_diagnostics
        .iter()
        .map(|d| (d.code(), d.start.unwrap_or(0), d.length.unwrap_or(0)))
        .collect();
    assert_eq!(pins, [(1128, 27, 6), (1005, 36, 0)]);
}

#[test]
fn binding_patterns_support_computed_names_and_nesting() {
    // tsc parses both clean: computed property names in object binding
    // elements, nested patterns in array binding elements.
    let source = parse_source_file(
        "a.ts".into(),
        "declare var f: any; let [{ [f(1)]: x } = f(0)] = []; let [[a], { b: [c] }] = f;"
            .to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
}

#[test]
fn parse_json_text_oracle_pins() {
    // Pins collected from ts.parseJsonText (vendor 6.0.3).
    type JsonPin = (&'static str, &'static [(u32, u32, u32)], Option<SyntaxKind>);
    let cases: &[JsonPin] = &[
        (
            "{ \"name\": \"p\", \"exports\": { \".\": \"./i.js\" } }",
            &[],
            Some(SyntaxKind::ObjectLiteralExpression),
        ),
        ("-5", &[], Some(SyntaxKind::PrefixUnaryExpression)),
        (
            "1 2",
            &[(1012, 2, 1)],
            Some(SyntaxKind::ArrayLiteralExpression),
        ),
        ("", &[], None),
        ("\"hello\"", &[], Some(SyntaxKind::StringLiteral)),
        (
            "[1, true, null]",
            &[],
            Some(SyntaxKind::ArrayLiteralExpression),
        ),
        // Unquoted keys and trailing commas are checker errors, not
        // parse errors.
        (
            "{ name: 1, }",
            &[],
            Some(SyntaxKind::ObjectLiteralExpression),
        ),
    ];
    for (text, diagnostics, expression_kind) in cases {
        let source = parse_json_text("a.json".into(), (*text).to_owned());
        // ts.parseJsonText stamps 134742016 on the root and every descendant,
        // including the EOF token. These flags select JS declaration serialization.
        let mut nodes = vec![source.root];
        while let Some(node) = nodes.pop() {
            let node = source.arena.node(node);
            assert_eq!(
                node.flags & 134742016,
                134742016,
                "JSON flags for {:?}",
                node.kind
            );
            for_each_child(&source.arena, node, |child| {
                nodes.push(child);
                false
            });
        }
        let pins: Vec<(u32, u32, u32)> = source
            .parse_diagnostics
            .iter()
            .map(|d| (d.code(), d.start.unwrap_or(0), d.length.unwrap_or(0)))
            .collect();
        assert_eq!(&pins, diagnostics, "diagnostics for {text:?}");

        let root = source
            .arena
            .node(source.root)
            .data()
            .as_source_file()
            .expect("source file root");
        let statements = source
            .arena
            .node_array(root.statements.expect("statements"));
        match expression_kind {
            None => assert!(statements.nodes.is_empty(), "statements for {text:?}"),
            Some(kind) => {
                let statement = source
                    .arena
                    .node(statements.nodes[0])
                    .data()
                    .as_expression_statement()
                    .expect("expression statement");
                assert_eq!(
                    source
                        .arena
                        .node(statement.expression.expect("expression"))
                        .kind,
                    *kind,
                    "expression kind for {text:?}"
                );
            }
        }
    }
}

#[test]
fn parse_json_text_does_not_publish_source_file_pragmas() {
    let source = parse_json_text(
        "a.json".into(),
        concat!(
            "/// <reference path=\"./dependency.ts\" />\n",
            "/// <reference types=\"pkg\" resolution-mode=\"invalid\" />\n",
            "/// <reference lib=\"es2023\" />\n",
            "/** @jsxRuntime automatic */\n",
            "// @ts-ignore\n",
            "{}",
        )
        .to_owned(),
    );

    assert!(source.parse_diagnostics.is_empty());
    assert!(source.referenced_files.is_empty());
    assert!(source.type_reference_directives.is_empty());
    assert!(source.lib_reference_directives.is_empty());
    assert!(!source.has_jsx_import_source_pragma);
    assert!(!source.has_jsx_runtime_pragma);
    assert!(source.comment_directives.is_empty());

    let unterminated = parse_json_text(
        "unterminated.json".into(),
        "/* @jsxRuntime automatic".to_owned(),
    );
    assert!(!unterminated.has_jsx_import_source_pragma);
    assert!(!unterminated.has_jsx_runtime_pragma);
}

#[test]
fn type_assertion_still_parses_in_standard_variant() {
    let source = parse_source_file(
        "a.ts".into(),
        "const e = <string>x;".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
}

#[test]
fn parse_source_file_drains_scanner_errors() {
    let source = parse_source_file(
        "a.ts".into(),
        "\"unterminated".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert_eq!(source.parse_diagnostics.len(), 1);
    assert_eq!(source.parse_diagnostics[0].code(), 1002);
    assert_eq!(source.parse_diagnostics[0].start, Some(13));
    assert_eq!(source.parse_diagnostics[0].length, Some(0));
}

#[test]
fn parse_source_file_builds_statement_tree() {
    let source = parse_source_file(
        "a.ts".into(),
        "let x = 1; const y = 2; if (x) { debugger; }".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    assert_eq!(statements.nodes.len(), 3);

    let variable_statement = source.arena.node(statements.nodes[0]);
    let NodeData::VariableStatement(variable_statement_data) = &variable_statement.data() else {
        panic!("expected variable statement");
    };
    let declaration_list = variable_statement_data
        .declaration_list
        .expect("declaration list");
    assert!(
        NodeFlags::from_bits(source.arena.node(declaration_list).flags).contains(NodeFlags::LET)
    );
    let declaration_list_data = source
        .arena
        .node(declaration_list)
        .data()
        .as_variable_declaration_list()
        .expect("variable declaration list");
    let declarations = source
        .arena
        .node_array(declaration_list_data.declarations.expect("declarations"));
    assert_eq!(declarations.nodes.len(), 1);
    let declaration = source
        .arena
        .node(declarations.nodes[0])
        .data()
        .as_variable_declaration()
        .expect("variable declaration");
    assert_eq!(
        source.arena.node(declaration.name.expect("name")).kind,
        SyntaxKind::Identifier
    );
    assert_eq!(
        source
            .arena
            .node(declaration.initializer.expect("initializer"))
            .kind,
        SyntaxKind::NumericLiteral
    );

    let const_statement = source.arena.node(statements.nodes[1]);
    let NodeData::VariableStatement(const_statement_data) = &const_statement.data() else {
        panic!("expected const variable statement");
    };
    let const_declaration_list = const_statement_data
        .declaration_list
        .expect("const declaration list");
    assert!(
        NodeFlags::from_bits(source.arena.node(const_declaration_list).flags)
            .contains(NodeFlags::CONST)
    );

    let if_statement = source
        .arena
        .node(statements.nodes[2])
        .data()
        .as_if_statement()
        .expect("if statement");
    let then_block = source
        .arena
        .node(if_statement.then_statement.expect("then statement"))
        .data()
        .as_block()
        .expect("then block");
    let block_statements = source
        .arena
        .node_array(then_block.statements.expect("block statements"));
    assert_eq!(block_statements.nodes.len(), 1);
    assert_eq!(
        source.arena.node(block_statements.nodes[0]).kind,
        SyntaxKind::DebuggerStatement
    );
}

#[test]
fn parse_import_and_ambient_function_declarations() {
    let source = parse_source_file(
        "a.ts".into(),
        "import {foo, baz} from \"foobarbaz\";\nfoo(baz);\ndeclare function fn7(x, y?, ...z);\ndeclare function fn9(...q: {}[]);\n".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    let kinds: Vec<SyntaxKind> = statements
        .nodes
        .iter()
        .map(|&statement| source.arena.node(statement).kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            SyntaxKind::ImportDeclaration,
            SyntaxKind::ExpressionStatement,
            SyntaxKind::FunctionDeclaration,
            SyntaxKind::FunctionDeclaration,
        ]
    );
    let NodeData::FunctionDeclaration(ambient) = &source.arena.node(statements.nodes[2]).data()
    else {
        panic!("expected function declaration");
    };
    assert!(ambient.modifiers.is_some());
    assert!(ambient.body.is_none());
}

#[test]
fn parse_primary_expression_shapes() {
    let source = parse_source_file(
        "a.ts".into(),
        "const arr = [1,,...x]; const obj = {a: 1, b, ...c, [d.e]: 2}; new.target; /x/g; const t = `a${b}c`;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    assert_eq!(statements.nodes.len(), 5);

    let initializer = |statement: NodeId| -> NodeId {
        let variable_statement = source
            .arena
            .node(statement)
            .data()
            .as_variable_statement()
            .expect("variable statement");
        let declaration_list = source
            .arena
            .node(
                variable_statement
                    .declaration_list
                    .expect("declaration list"),
            )
            .data()
            .as_variable_declaration_list()
            .expect("declaration list data");
        let declarations = source
            .arena
            .node_array(declaration_list.declarations.expect("declarations"));
        source
            .arena
            .node(declarations.nodes[0])
            .data()
            .as_variable_declaration()
            .expect("declaration")
            .initializer
            .expect("initializer")
    };

    let arr = initializer(statements.nodes[0]);
    let arr_data = source
        .arena
        .node(arr)
        .data()
        .as_array_literal_expression()
        .expect("array literal");
    let arr_elements = source
        .arena
        .node_array(arr_data.elements.expect("array elements"));
    assert_eq!(
        arr_elements
            .nodes
            .iter()
            .map(|id| source.arena.node(*id).kind)
            .collect::<Vec<_>>(),
        vec![
            SyntaxKind::NumericLiteral,
            SyntaxKind::OmittedExpression,
            SyntaxKind::SpreadElement,
        ]
    );

    let obj = initializer(statements.nodes[1]);
    let obj_data = source
        .arena
        .node(obj)
        .data()
        .as_object_literal_expression()
        .expect("object literal");
    let properties = source
        .arena
        .node_array(obj_data.properties.expect("properties"));
    assert_eq!(
        properties
            .nodes
            .iter()
            .map(|id| source.arena.node(*id).kind)
            .collect::<Vec<_>>(),
        vec![
            SyntaxKind::PropertyAssignment,
            SyntaxKind::ShorthandPropertyAssignment,
            SyntaxKind::SpreadAssignment,
            SyntaxKind::PropertyAssignment,
        ]
    );
    let computed_property = source
        .arena
        .node(properties.nodes[3])
        .data()
        .as_property_assignment()
        .expect("computed property assignment")
        .name
        .expect("computed name");
    assert_eq!(
        source.arena.node(computed_property).kind,
        SyntaxKind::ComputedPropertyName
    );

    let new_target = source
        .arena
        .node(statements.nodes[2])
        .data()
        .as_expression_statement()
        .expect("new.target statement")
        .expression
        .expect("new.target expression");
    assert_eq!(source.arena.node(new_target).kind, SyntaxKind::MetaProperty);

    let regex = source
        .arena
        .node(statements.nodes[3])
        .data()
        .as_expression_statement()
        .expect("regex statement")
        .expression
        .expect("regex expression");
    assert_eq!(
        source.arena.node(regex).kind,
        SyntaxKind::RegularExpressionLiteral
    );

    let template = initializer(statements.nodes[4]);
    assert_eq!(
        source.arena.node(template).kind,
        SyntaxKind::TemplateExpression
    );
}

#[test]
fn parse_member_and_call_expression_shapes() {
    let source = parse_source_file(
        "a.ts".into(),
        "foo.bar(1, ...xs); obj?.prop?.[key]?.(arg); tag<T>`x${y}z`; new Foo<T>(arg); x!.y;"
            .to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    assert_eq!(statements.nodes.len(), 5);

    let call_statement = source
        .arena
        .node(statements.nodes[0])
        .data()
        .as_expression_statement()
        .expect("call statement");
    let call = source
        .arena
        .node(call_statement.expression.expect("call expression"))
        .data()
        .as_call_expression()
        .expect("call expression");
    assert_eq!(
        source.arena.node(call.expression.expect("callee")).kind,
        SyntaxKind::PropertyAccessExpression
    );
    let call_arguments = source
        .arena
        .node_array(call.arguments.expect("call arguments"));
    assert_eq!(call_arguments.nodes.len(), 2);
    assert_eq!(
        source.arena.node(call_arguments.nodes[1]).kind,
        SyntaxKind::SpreadElement
    );

    let optional_call_statement = source
        .arena
        .node(statements.nodes[1])
        .data()
        .as_expression_statement()
        .expect("optional call statement");
    let optional_call = source
        .arena
        .node(optional_call_statement.expression.expect("optional call"))
        .data()
        .as_call_expression()
        .expect("optional call expression");
    assert!(optional_call.question_dot_token.is_some());
    assert_eq!(
        source
            .arena
            .node(optional_call.expression.expect("optional callee"))
            .kind,
        SyntaxKind::ElementAccessExpression
    );

    let tagged_statement = source
        .arena
        .node(statements.nodes[2])
        .data()
        .as_expression_statement()
        .expect("tagged template statement");
    let tagged = source
        .arena
        .node(tagged_statement.expression.expect("tagged template"))
        .data()
        .as_tagged_template_expression()
        .expect("tagged template expression");
    assert!(tagged.type_arguments.is_some());
    assert_eq!(
        source.arena.node(tagged.template.expect("template")).kind,
        SyntaxKind::TemplateExpression
    );

    let new_statement = source
        .arena
        .node(statements.nodes[3])
        .data()
        .as_expression_statement()
        .expect("new expression statement");
    let new_expression = source
        .arena
        .node(new_statement.expression.expect("new expression"))
        .data()
        .as_new_expression()
        .expect("new expression");
    assert!(new_expression.type_arguments.is_some());
    assert_eq!(
        source
            .arena
            .node_array(new_expression.arguments.expect("new arguments"))
            .nodes
            .len(),
        1
    );

    let non_null_statement = source
        .arena
        .node(statements.nodes[4])
        .data()
        .as_expression_statement()
        .expect("non-null statement");
    let property_access = source
        .arena
        .node(non_null_statement.expression.expect("property access"))
        .data()
        .as_property_access_expression()
        .expect("property access expression");
    assert_eq!(
        source
            .arena
            .node(property_access.expression.expect("non-null base"))
            .kind,
        SyntaxKind::NonNullExpression
    );
}

#[test]
fn parse_unary_update_await_and_yield_shapes() {
    let source = parse_source_file(
        "a.ts".into(),
        "++a; b--; delete obj.x; typeof y; void z; await q; const g = function*(){ yield; yield* q; }; const h = async function(){ await q; };".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    assert_eq!(statements.nodes.len(), 8);

    let expression_statement_expression = |index: usize| -> NodeId {
        source
            .arena
            .node(statements.nodes[index])
            .data()
            .as_expression_statement()
            .expect("expression statement")
            .expression
            .expect("expression")
    };

    assert_eq!(
        source.arena.node(expression_statement_expression(0)).kind,
        SyntaxKind::PrefixUnaryExpression
    );
    assert_eq!(
        source.arena.node(expression_statement_expression(1)).kind,
        SyntaxKind::PostfixUnaryExpression
    );
    assert_eq!(
        source.arena.node(expression_statement_expression(2)).kind,
        SyntaxKind::DeleteExpression
    );
    assert_eq!(
        source.arena.node(expression_statement_expression(3)).kind,
        SyntaxKind::TypeOfExpression
    );
    assert_eq!(
        source.arena.node(expression_statement_expression(4)).kind,
        SyntaxKind::VoidExpression
    );
    assert_eq!(
        source.arena.node(expression_statement_expression(5)).kind,
        SyntaxKind::AwaitExpression
    );

    let variable_initializer = |index: usize| -> NodeId {
        let variable_statement = source
            .arena
            .node(statements.nodes[index])
            .data()
            .as_variable_statement()
            .expect("variable statement");
        let declaration_list = source
            .arena
            .node(
                variable_statement
                    .declaration_list
                    .expect("declaration list"),
            )
            .data()
            .as_variable_declaration_list()
            .expect("declaration list data");
        let declarations = source
            .arena
            .node_array(declaration_list.declarations.expect("declarations"));
        source
            .arena
            .node(declarations.nodes[0])
            .data()
            .as_variable_declaration()
            .expect("declaration")
            .initializer
            .expect("initializer")
    };

    let generator = source
        .arena
        .node(variable_initializer(6))
        .data()
        .as_function_expression()
        .expect("generator function expression");
    let generator_body = source
        .arena
        .node(generator.body.expect("generator body"))
        .data()
        .as_block()
        .expect("generator body block");
    let generator_statements = source
        .arena
        .node_array(generator_body.statements.expect("generator statements"));
    assert_eq!(generator_statements.nodes.len(), 2);
    for statement in generator_statements.nodes {
        let expression = source
            .arena
            .node(*statement)
            .data()
            .as_expression_statement()
            .expect("yield expression statement")
            .expression
            .expect("yield expression");
        assert_eq!(
            source.arena.node(expression).kind,
            SyntaxKind::YieldExpression
        );
    }

    let async_function = source
        .arena
        .node(variable_initializer(7))
        .data()
        .as_function_expression()
        .expect("async function expression");
    let async_body = source
        .arena
        .node(async_function.body.expect("async body"))
        .data()
        .as_block()
        .expect("async body block");
    let async_statements = source
        .arena
        .node_array(async_body.statements.expect("async statements"));
    let await_expression = source
        .arena
        .node(async_statements.nodes[0])
        .data()
        .as_expression_statement()
        .expect("await expression statement")
        .expression
        .expect("await expression");
    assert_eq!(
        source.arena.node(await_expression).kind,
        SyntaxKind::AwaitExpression
    );
}

fn expression_statements(source: &SourceFile) -> Vec<NodeId> {
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    statements
        .nodes
        .iter()
        .map(|&statement| {
            source
                .arena
                .node(statement)
                .data()
                .as_expression_statement()
                .expect("expression statement")
                .expression
                .expect("expression")
        })
        .collect()
}

fn binary_parts(source: &SourceFile, id: NodeId) -> (NodeId, SyntaxKind, NodeId) {
    let binary = source
        .arena
        .node(id)
        .data()
        .as_binary_expression()
        .expect("binary expression");
    (
        binary.left.expect("left"),
        source
            .arena
            .node(binary.operator_token.expect("operator token"))
            .kind,
        binary.right.expect("right"),
    )
}

#[test]
fn parse_binary_expression_precedence_shapes() {
    let source = parse_source_file(
        "a.ts".into(),
        "1 + 2 * 3; 2 ** 3 ** 4; a >> b >>> c; x, y;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    assert_eq!(expressions.len(), 4);

    let (_, plus, multiply) = binary_parts(&source, expressions[0]);
    assert_eq!(plus, SyntaxKind::PlusToken);
    let (_, asterisk, _) = binary_parts(&source, multiply);
    assert_eq!(asterisk, SyntaxKind::AsteriskToken);

    let (base, outer_exponent, tower) = binary_parts(&source, expressions[1]);
    assert_eq!(outer_exponent, SyntaxKind::AsteriskAsteriskToken);
    assert_eq!(source.arena.node(base).kind, SyntaxKind::NumericLiteral);
    let (_, inner_exponent, _) = binary_parts(&source, tower);
    assert_eq!(inner_exponent, SyntaxKind::AsteriskAsteriskToken);

    let (shift, unsigned_shift, _) = binary_parts(&source, expressions[2]);
    assert_eq!(
        unsigned_shift,
        SyntaxKind::GreaterThanGreaterThanGreaterThanToken
    );
    let (_, signed_shift, _) = binary_parts(&source, shift);
    assert_eq!(signed_shift, SyntaxKind::GreaterThanGreaterThanToken);

    let (_, comma, _) = binary_parts(&source, expressions[3]);
    assert_eq!(comma, SyntaxKind::CommaToken);
}

#[test]
fn parse_relational_chain_not_type_arguments() {
    let source = parse_source_file(
        "a.ts".into(),
        "a < b > c;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    let (less, greater, _) = binary_parts(&source, expressions[0]);
    assert_eq!(greater, SyntaxKind::GreaterThanToken);
    let (_, less_operator, _) = binary_parts(&source, less);
    assert_eq!(less_operator, SyntaxKind::LessThanToken);
}

/// tsgo tryParseTypeArgumentsInExpression (parser.go:5332) tries type
/// arguments in an expression only on `<`, or on `<<`, which its rescan
/// splits, and never in a JavaScript file. The trees are tsgo's.
#[test]
fn type_arguments_in_an_expression_are_tried_on_less_than_outside_javascript() {
    let type_argument_kinds = |file: &str, text: &str, script_kind: ScriptKind| {
        let source = parse_source_file(
            file.into(),
            text.to_owned(),
            ParseOptions {
                script_kind,
                ..ParseOptions::default()
            },
            None,
        );
        assert!(source.parse_diagnostics.is_empty(), "{text}");
        let expression = expression_statements(&source)[0];
        match source.arena.node(expression).data() {
            NodeData::CallExpression(call) => Some(
                source
                    .arena
                    .node_array(call.type_arguments.expect("type arguments"))
                    .nodes
                    .iter()
                    .map(|&argument| source.arena.node(argument).kind)
                    .collect::<Vec<_>>(),
            ),
            // Not a call: a relational chain.
            _ => None,
        }
    };
    // `<<` is split: a generic function type is the call's type argument.
    assert_eq!(
        type_argument_kinds("a.ts", "f<<T>(x: T) => T>(g);", ScriptKind::Ts),
        Some(vec![SyntaxKind::FunctionType])
    );
    assert_eq!(
        type_argument_kinds("a.ts", "f<string>(g);", ScriptKind::Ts),
        Some(vec![SyntaxKind::StringKeyword])
    );
    // A JavaScript file has no type arguments: `(f < string) > (g)`.
    assert_eq!(
        type_argument_kinds("a.js", "f<string>(g);", ScriptKind::Js),
        None
    );
}

#[test]
fn parse_as_satisfies_and_type_assertion() {
    let source = parse_source_file(
        "a.ts".into(),
        "x as T; y satisfies U; <T>z;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    assert_eq!(
        source.arena.node(expressions[0]).kind,
        SyntaxKind::AsExpression
    );
    assert_eq!(
        source.arena.node(expressions[1]).kind,
        SyntaxKind::SatisfiesExpression
    );
    assert_eq!(
        source.arena.node(expressions[2]).kind,
        SyntaxKind::TypeAssertionExpression
    );
}

#[test]
fn as_on_new_line_breaks_binary_loop() {
    let source = parse_source_file(
        "a.ts".into(),
        "x\nas;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    assert_eq!(expressions.len(), 2);
    assert_eq!(
        source.arena.node(expressions[0]).kind,
        SyntaxKind::Identifier
    );
    assert_eq!(
        source.arena.node(expressions[1]).kind,
        SyntaxKind::Identifier
    );
}

#[test]
fn unary_left_of_exponent_reports_17006_but_still_parses() {
    let source = parse_source_file(
        "a.ts".into(),
        "-x ** 2;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert_eq!(source.parse_diagnostics.len(), 1);
    assert_eq!(source.parse_diagnostics[0].code(), 17006);
    assert_eq!(
        source.parse_diagnostics[0].message_text(),
        "An unary expression with the '-' operator is not allowed in the left-hand side of an exponentiation expression. Consider enclosing the expression in parentheses."
    );
    let expressions = expression_statements(&source);
    let (negated, exponent, _) = binary_parts(&source, expressions[0]);
    assert_eq!(exponent, SyntaxKind::AsteriskAsteriskToken);
    assert_eq!(
        source.arena.node(negated).kind,
        SyntaxKind::PrefixUnaryExpression
    );
}

#[test]
fn parse_assignment_right_associative_and_rescanned_operator() {
    let source = parse_source_file(
        "a.ts".into(),
        "a = b = c; x >>= y;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);

    let (left, equals, chained) = binary_parts(&source, expressions[0]);
    assert_eq!(equals, SyntaxKind::EqualsToken);
    assert_eq!(source.arena.node(left).kind, SyntaxKind::Identifier);
    let (_, inner_equals, _) = binary_parts(&source, chained);
    assert_eq!(inner_equals, SyntaxKind::EqualsToken);

    let (_, shift_assign, _) = binary_parts(&source, expressions[1]);
    assert_eq!(shift_assign, SyntaxKind::GreaterThanGreaterThanEqualsToken);
}

#[test]
fn assignment_to_non_lhs_leaves_equals_for_outer_context() {
    let source = parse_source_file(
        "a.ts".into(),
        "a + b = c;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(!source.parse_diagnostics.is_empty());
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    let first = source
        .arena
        .node(statements.nodes[0])
        .data()
        .as_expression_statement()
        .expect("expression statement")
        .expression
        .expect("expression");
    let (_, plus, _) = binary_parts(&source, first);
    assert_eq!(plus, SyntaxKind::PlusToken);
}

#[test]
fn parse_conditional_expression_shapes() {
    let source = parse_source_file(
        "a.ts".into(),
        "a ? b : c ? d : e;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    let conditional = source
        .arena
        .node(expressions[0])
        .data()
        .as_conditional_expression()
        .expect("conditional expression");
    let when_false = conditional.when_false.expect("when false");
    assert_eq!(
        source.arena.node(when_false).kind,
        SyntaxKind::ConditionalExpression
    );
}

#[test]
fn conditional_missing_colon_recovers_with_missing_when_false() {
    let source = parse_source_file(
        "a.ts".into(),
        "a ? b;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(!source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    let conditional = source
        .arena
        .node(expressions[0])
        .data()
        .as_conditional_expression()
        .expect("conditional expression");
    let colon = conditional.colon_token.expect("colon token");
    let colon_node = source.arena.node(colon);
    assert_eq!(colon_node.pos, colon_node.end);
    let when_false = conditional.when_false.expect("when false");
    let when_false_node = source.arena.node(when_false);
    assert_eq!(when_false_node.pos, when_false_node.end);
}

#[test]
fn parse_arrow_function_shapes() {
    let source = parse_source_file(
        "a.ts".into(),
        "x => x; (a, b) => a; () => 1; (...xs) => xs; (a) => { return a; };".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    assert_eq!(expressions.len(), 5);

    for &expression in &expressions {
        assert_eq!(
            source.arena.node(expression).kind,
            SyntaxKind::ArrowFunction
        );
    }

    let simple = source
        .arena
        .node(expressions[0])
        .data()
        .as_arrow_function()
        .expect("simple arrow");
    let simple_parameters = source
        .arena
        .node_array(simple.parameters.expect("parameters"));
    assert_eq!(simple_parameters.nodes.len(), 1);
    assert!(simple.equals_greater_than_token.is_some());

    let two_parameters = source
        .arena
        .node(expressions[1])
        .data()
        .as_arrow_function()
        .expect("two-parameter arrow");
    assert_eq!(
        source
            .arena
            .node_array(two_parameters.parameters.expect("parameters"))
            .nodes
            .len(),
        2
    );

    let rest = source
        .arena
        .node(expressions[3])
        .data()
        .as_arrow_function()
        .expect("rest arrow");
    let rest_parameters = source
        .arena
        .node_array(rest.parameters.expect("parameters"));
    let rest_parameter = source
        .arena
        .node(rest_parameters.nodes[0])
        .data()
        .as_parameter()
        .expect("rest parameter");
    assert!(rest_parameter.dot_dot_dot_token.is_some());

    let block_body = source
        .arena
        .node(expressions[4])
        .data()
        .as_arrow_function()
        .expect("block-body arrow");
    assert_eq!(
        source.arena.node(block_body.body.expect("body")).kind,
        SyntaxKind::Block
    );
}

#[test]
fn parse_async_arrow_and_line_break_asi() {
    let source = parse_source_file(
        "a.ts".into(),
        "async x => x; async (a) => a; async\ny => y;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    assert_eq!(expressions.len(), 4);

    for &expression in &expressions[..2] {
        let arrow = source
            .arena
            .node(expression)
            .data()
            .as_arrow_function()
            .expect("async arrow");
        assert!(arrow.modifiers.is_some());
    }

    assert_eq!(
        source.arena.node(expressions[2]).kind,
        SyntaxKind::Identifier
    );
    assert_eq!(
        source.arena.node(expressions[3]).kind,
        SyntaxKind::ArrowFunction
    );
}

#[test]
fn parenthesized_expression_not_mistaken_for_arrow() {
    let source = parse_source_file(
        "a.ts".into(),
        "(a, b); (a);".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    for &expression in &expressions {
        assert_eq!(
            source.arena.node(expression).kind,
            SyntaxKind::ParenthesizedExpression
        );
    }
}

#[test]
fn conditional_when_true_rejects_arrow_return_type() {
    let source = parse_source_file(
        "a.ts".into(),
        "a ? (b): c => d;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    let conditional = source
        .arena
        .node(expressions[0])
        .data()
        .as_conditional_expression()
        .expect("conditional expression");
    assert_eq!(
        source
            .arena
            .node(conditional.when_true.expect("when true"))
            .kind,
        SyntaxKind::ParenthesizedExpression
    );
    assert_eq!(
        source
            .arena
            .node(conditional.when_false.expect("when false"))
            .kind,
        SyntaxKind::ArrowFunction
    );
}

#[test]
fn function_expression_parses_real_parameters() {
    let source = parse_source_file(
        "a.ts".into(),
        "(function (this: T, a, b = 1) { return a; });".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let expressions = expression_statements(&source);
    let parenthesized = source
        .arena
        .node(expressions[0])
        .data()
        .as_parenthesized_expression()
        .expect("parenthesized expression");
    let function = source
        .arena
        .node(parenthesized.expression.expect("function expression"))
        .data()
        .as_function_expression()
        .expect("function expression");
    let parameters = source
        .arena
        .node_array(function.parameters.expect("parameters"));
    assert_eq!(parameters.nodes.len(), 3);
    let default_parameter = source
        .arena
        .node(parameters.nodes[2])
        .data()
        .as_parameter()
        .expect("defaulted parameter");
    assert!(default_parameter.initializer.is_some());
}

#[test]
fn same_start_dedup_and_finish_node_error_transfer() {
    let mut parser = Parser::new("a.ts".into(), "", LanguageVariant::Standard, false);
    parser.next_token();

    parser.parse_error_at_position(0, 0, &gen::Identifier_expected, &[]);
    parser.parse_error_at_position(0, 0, &gen::Unexpected_token, &[]);
    let first = parser.create_missing_node(SyntaxKind::Identifier, false, None, &[]);
    let second = parser.create_missing_node(SyntaxKind::Identifier, false, None, &[]);

    assert_eq!(parser.parse_diagnostics.len(), 1);
    assert!(NodeFlags::from_bits(parser.arena.node(first).flags)
        .contains(NodeFlags::THIS_NODE_HAS_ERROR));
    assert!(!NodeFlags::from_bits(parser.arena.node(second).flags)
        .contains(NodeFlags::THIS_NODE_HAS_ERROR));
}

#[test]
fn parse_token_node_consumes_current_token() {
    let mut parser = Parser::new("a.ts".into(), ";", LanguageVariant::Standard, false);
    parser.next_token();

    let token = parser.parse_token_node();

    assert_eq!(parser.arena.node(token).kind, SyntaxKind::SemicolonToken);
    assert_eq!(parser.token(), SyntaxKind::EndOfFileToken);
}

#[test]
fn expected_optional_context_and_speculation_restore_parser_state() {
    let mut parser = Parser::new("a.ts".into(), ";x", LanguageVariant::Standard, false);
    parser.next_token();

    assert!(parser.parse_optional(SyntaxKind::SemicolonToken));
    assert_eq!(parser.node_pos(), 1);
    assert!(!parser.parse_expected(SyntaxKind::CommaToken, None));
    assert_eq!(parser.parse_diagnostics.len(), 1);

    let context_node = parser.do_in_context(NodeFlags::AWAIT_CONTEXT, NodeFlags::NONE, |parser| {
        parser.create_missing_node(SyntaxKind::Identifier, false, None, &[])
    });
    assert!(NodeFlags::from_bits(parser.arena.node(context_node).flags)
        .contains(NodeFlags::AWAIT_CONTEXT));

    let result: Option<NodeId> = parser.try_parse(|parser| {
        parser.parse_error_at_current_token(&gen::Unexpected_token, &[]);
        parser.next_token();
        None
    });
    assert!(result.is_none());
    assert_eq!(parser.token(), SyntaxKind::Identifier);
    assert_eq!(parser.parse_diagnostics.len(), 1);

    let lookahead = parser.look_ahead(|parser| {
        parser.next_token();
        parser.token()
    });
    assert_eq!(lookahead, SyntaxKind::EndOfFileToken);
    assert_eq!(parser.token(), SyntaxKind::Identifier);
}

#[test]
fn nested_lists_release_their_elements_above_retained_outer_siblings() {
    let mut parser = Parser::new(
        "a.ts".into(),
        "f(a, g(b, c), d); h(e,);",
        LanguageVariant::Standard,
        false,
    );
    parser.next_token();
    let outer = parser.start_node_list();
    let retained = parser.create_missing_node(SyntaxKind::Identifier, false, None, &[]);
    parser.node_stack.push(retained);
    let statements = parser.parse_list(ParsingContext::SourceElements, |parser| {
        Some(parser.parse_source_element())
    });
    assert_eq!(parser.node_stack, [retained]);
    assert_eq!(parser.arena.node_array(statements).nodes.len(), 2);
    // Inner g's arguments finish first; each array contains only its own
    // suffix, and source statements are allocated last.
    let arrays = parser.arena.node_arrays();
    assert_eq!(arrays.len(), 4);
    let kinds: Vec<_> = (0..4)
        .map(|index| {
            parser
                .arena
                .node_array(crate::NodeArrayId::new(index))
                .nodes
                .iter()
                .map(|&node| parser.arena.node(node).kind)
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        kinds,
        [
            vec![SyntaxKind::Identifier, SyntaxKind::Identifier],
            vec![
                SyntaxKind::Identifier,
                SyntaxKind::CallExpression,
                SyntaxKind::Identifier
            ],
            vec![SyntaxKind::Identifier],
            vec![
                SyntaxKind::ExpressionStatement,
                SyntaxKind::ExpressionStatement
            ],
        ]
    );
    assert!(
        parser
            .arena
            .node_array(crate::NodeArrayId::new(2))
            .has_trailing_comma
    );
    parser.truncate_node_list(outer);
    assert!(parser.node_stack.is_empty());
}

#[test]
fn failed_parameter_list_releases_nested_lists_and_restores_its_outer_frame() {
    let mut parser = Parser::new(
        "a.ts".into(),
        "a = f(b, c), @dec() )",
        LanguageVariant::Standard,
        false,
    );
    parser.next_token();
    let outer = parser.start_node_list();
    let retained = parser.create_missing_node(SyntaxKind::Identifier, false, None, &[]);
    parser.node_stack.push(retained);
    parser.parsing_context = ParsingContext::SourceElements.bit();
    let arrays_before = parser.arena.node_arrays().len();
    let parameters = parser.parse_delimited_list_worker(
        ParsingContext::Parameters,
        |parser| parser.parse_parameter_for_speculation(false),
        false,
    );
    assert!(parameters.is_none());
    assert_eq!(parser.parsing_context, ParsingContext::SourceElements.bit());
    assert_eq!(parser.node_stack, [retained]);
    #[cfg(debug_assertions)]
    assert_eq!(parser.node_list_marks, [outer]);
    assert_eq!(parser.token(), SyntaxKind::CloseParenToken);
    // The completed nested arrays survive; the failed parameter array is
    // never allocated. This step changes temporary ownership only.
    assert_eq!(parser.arena.node_arrays().len() - arrays_before, 3);
    parser.truncate_node_list(outer);
}

#[test]
fn delimited_list_tracks_trailing_comma() {
    let mut parser = Parser::new("a.ts".into(), "this,)", LanguageVariant::Standard, false);
    parser.next_token();

    let list = parser.parse_delimited_list(
        ParsingContext::ArgumentExpressions,
        |parser| Some(parser.parse_token_node()),
        false,
    );
    let list = parser.arena.node_array(list);

    assert_eq!(list.nodes.len(), 1);
    assert!(list.has_trailing_comma);
    assert_eq!(parser.token(), SyntaxKind::CloseParenToken);
}

/// tsgo NodeList.HasTrailingComma: the list ends after its last element.
/// A semicolon consumed as an object literal delimiter after the last member
/// counts, one between members does not.
#[test]
fn delimited_list_trailing_comma_is_the_list_extending_past_its_last_element() {
    for (text, expected) in [
        ("x = { a: 1; };", true),
        ("x = { a: 1; b: 2 };", false),
        ("x = { a: 1, };", true),
        ("x = { a: 1 };", false),
    ] {
        let parsed = parse_source_file("a.ts".into(), text.into(), ParseOptions::default(), None);
        let literal = parsed
            .arena
            .node_ids()
            .find(|id| parsed.arena.node(*id).kind == SyntaxKind::ObjectLiteralExpression)
            .expect("object literal");
        let NodeData::ObjectLiteralExpression(data) = &parsed.arena.node(literal).data() else {
            unreachable!("object literal data")
        };
        let properties = parsed
            .arena
            .node_array(data.properties.expect("properties"));
        assert_eq!(properties.has_trailing_comma, expected, "{text}");
    }
}

#[test]
fn delimited_list_reports_missing_commas_and_keeps_progressing() {
    let mut parser = Parser::new(
        "a.ts".into(),
        "this this)",
        LanguageVariant::Standard,
        false,
    );
    parser.next_token();

    let list = parser.parse_delimited_list(
        ParsingContext::ArgumentExpressions,
        |parser| Some(parser.parse_token_node()),
        false,
    );
    let list = parser.arena.node_array(list);

    assert_eq!(list.nodes.len(), 2);
    assert!(!list.has_trailing_comma);
    assert_eq!(parser.token(), SyntaxKind::CloseParenToken);
    assert_eq!(parser.parse_diagnostics.len(), 1);
    assert_eq!(parser.parse_diagnostics[0].code(), 1005);
    assert_eq!(parser.parse_diagnostics[0].message_text(), "',' expected.");
}

#[test]
fn list_recovery_aborts_when_outer_context_can_consume_token() {
    let mut parser = Parser::new("a.ts".into(), "}", LanguageVariant::Standard, false);
    parser.next_token();
    parser.parsing_context |= ParsingContext::BlockStatements.bit();

    let list = parser.parse_delimited_list(
        ParsingContext::ArgumentExpressions,
        |parser| Some(parser.parse_token_node()),
        false,
    );

    assert!(parser.arena.node_array(list).nodes.is_empty());
    assert_eq!(parser.token(), SyntaxKind::CloseBraceToken);
    assert_eq!(parser.parse_diagnostics.len(), 1);
    assert_eq!(parser.parse_diagnostics[0].code(), 1135);
}

#[test]
fn parse_list_skips_unrecoverable_tokens() {
    let mut parser = Parser::new("a.ts".into(), "x case", LanguageVariant::Standard, false);
    parser.next_token();

    let list = parser.parse_list(ParsingContext::SwitchClauses, |parser| {
        Some(parser.parse_token_node())
    });

    let list = parser.arena.node_array(list);
    assert_eq!(list.nodes.len(), 1);
    assert_eq!(
        parser.arena.node(list.nodes[0]).kind,
        SyntaxKind::CaseKeyword
    );
    assert_eq!(parser.token(), SyntaxKind::EndOfFileToken);
    assert_eq!(parser.parse_diagnostics.len(), 1);
    assert_eq!(parser.parse_diagnostics[0].code(), 1130);
}

fn variable_types(source: &SourceFile) -> Vec<NodeId> {
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));
    statements
        .nodes
        .iter()
        .map(|&statement| {
            let NodeData::VariableStatement(data) = &source.arena.node(statement).data() else {
                panic!("expected variable statement");
            };
            let list = source
                .arena
                .node(data.declaration_list.expect("declaration list"))
                .data()
                .as_variable_declaration_list()
                .expect("variable declaration list");
            let declarations = source
                .arena
                .node_array(list.declarations.expect("declarations"));
            source
                .arena
                .node(declarations.nodes[0])
                .data()
                .as_variable_declaration()
                .expect("variable declaration")
                .r#type
                .expect("type annotation")
        })
        .collect()
}

#[test]
fn parse_type_reference_and_postfix_shapes() {
    let source = parse_source_file(
        "a.ts".into(),
        "let a: string; let b: Array<number>; let c: ns.Entity<string>[]; let d: A[\"k\"]; let e: string!; let f: ?string;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let types = variable_types(&source);
    assert_eq!(source.arena.node(types[0]).kind, SyntaxKind::StringKeyword);

    let NodeData::TypeReference(array_ref) = &source.arena.node(types[1]).data() else {
        panic!("expected type reference");
    };
    assert!(array_ref.type_arguments.is_some());

    let NodeData::ArrayType(array) = &source.arena.node(types[2]).data() else {
        panic!("expected array type");
    };
    let NodeData::TypeReference(qualified) = &source
        .arena
        .node(array.element_type.expect("element"))
        .data()
    else {
        panic!("expected type reference element");
    };
    assert_eq!(
        source
            .arena
            .node(qualified.type_name.expect("type name"))
            .kind,
        SyntaxKind::QualifiedName
    );

    assert_eq!(
        source.arena.node(types[3]).kind,
        SyntaxKind::IndexedAccessType
    );
    assert_eq!(
        source.arena.node(types[4]).kind,
        SyntaxKind::JSDocNonNullableType
    );
    assert_eq!(
        source.arena.node(types[5]).kind,
        SyntaxKind::JSDocNullableType
    );
}

#[test]
fn union_and_intersection_callbacks_keep_constituent_and_diagnostic_order() {
    let source =
        parse_ts("type U = | A & B | () => void; type I = & X & new () => Y; type M = A | ;");
    let kinds: Vec<_> = source
        .arena
        .nodes()
        .iter()
        .map(|node| node.kind)
        .filter(|kind| {
            matches!(
                kind,
                SyntaxKind::UnionType
                    | SyntaxKind::IntersectionType
                    | SyntaxKind::FunctionType
                    | SyntaxKind::ConstructorType
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            SyntaxKind::IntersectionType,
            SyntaxKind::FunctionType,
            SyntaxKind::UnionType,
            SyntaxKind::ConstructorType,
            SyntaxKind::IntersectionType,
            SyntaxKind::UnionType,
        ]
    );
    let codes: Vec<_> = source.parse_diagnostics.iter().map(|d| d.code()).collect();
    assert_eq!(
        codes,
        [
            gen::Function_type_notation_must_be_parenthesized_when_used_in_a_union_type.code,
            gen::Constructor_type_notation_must_be_parenthesized_when_used_in_an_intersection_type
                .code,
            gen::Type_expected.code,
        ]
    );
}

#[test]
fn parse_union_intersection_and_type_operators() {
    let source = parse_source_file(
        "a.ts".into(),
        "let a: A | B & C; let b: keyof A; let c: readonly string[]; let d: unique symbol;"
            .to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let types = variable_types(&source);
    let NodeData::UnionType(union) = &source.arena.node(types[0]).data() else {
        panic!("expected union type");
    };
    let members = source.arena.node_array(union.types.expect("types"));
    assert_eq!(members.nodes.len(), 2);
    assert_eq!(
        source.arena.node(members.nodes[1]).kind,
        SyntaxKind::IntersectionType
    );
    assert_eq!(source.arena.node(types[1]).kind, SyntaxKind::TypeOperator);
    let NodeData::TypeOperator(readonly_array) = &source.arena.node(types[2]).data() else {
        panic!("expected type operator");
    };
    assert_eq!(
        source
            .arena
            .node(readonly_array.r#type.expect("operand"))
            .kind,
        SyntaxKind::ArrayType
    );
    assert_eq!(source.arena.node(types[3]).kind, SyntaxKind::TypeOperator);
}

#[test]
fn parse_object_type_member_shapes() {
    let source = parse_source_file(
        "a.ts".into(),
        "let o: { a: string; readonly b?: number, m<T>(x: T): T; (x: number): void; new (): any; [k: string]: any; get p(): number; set p(v); };".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let types = variable_types(&source);
    let NodeData::TypeLiteral(literal) = &source.arena.node(types[0]).data() else {
        panic!("expected type literal");
    };
    let members = source.arena.node_array(literal.members.expect("members"));
    let kinds: Vec<SyntaxKind> = members
        .nodes
        .iter()
        .map(|&member| source.arena.node(member).kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            SyntaxKind::PropertySignature,
            SyntaxKind::PropertySignature,
            SyntaxKind::MethodSignature,
            SyntaxKind::CallSignature,
            SyntaxKind::ConstructSignature,
            SyntaxKind::IndexSignature,
            SyntaxKind::GetAccessor,
            SyntaxKind::SetAccessor,
        ]
    );
    let NodeData::PropertySignature(readonly_property) =
        &source.arena.node(members.nodes[1]).data()
    else {
        panic!("expected property signature");
    };
    assert!(readonly_property.modifiers.is_some());
    assert!(readonly_property.question_token.is_some());
}

#[test]
fn parse_tuple_function_and_constructor_types() {
    let source = parse_source_file(
        "a.ts".into(),
        "let t: [string, number?, ...boolean[], name: string]; let f: (a: string) => void; let g: new () => any; let h: abstract new () => any;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let types = variable_types(&source);
    let NodeData::TupleType(tuple) = &source.arena.node(types[0]).data() else {
        panic!("expected tuple type");
    };
    let elements = source.arena.node_array(tuple.elements.expect("elements"));
    let kinds: Vec<SyntaxKind> = elements
        .nodes
        .iter()
        .map(|&element| source.arena.node(element).kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            SyntaxKind::StringKeyword,
            SyntaxKind::OptionalType,
            SyntaxKind::RestType,
            SyntaxKind::NamedTupleMember,
        ]
    );
    assert_eq!(source.arena.node(types[1]).kind, SyntaxKind::FunctionType);
    assert_eq!(
        source.arena.node(types[2]).kind,
        SyntaxKind::ConstructorType
    );
    let NodeData::ConstructorType(abstract_ctor) = &source.arena.node(types[3]).data() else {
        panic!("expected constructor type");
    };
    assert!(abstract_ctor.modifiers.is_some());
}

#[test]
fn parse_conditional_infer_typeof_and_import_types() {
    let source = parse_source_file(
        "a.ts".into(),
        "let a: T extends U ? V : W; let b: T extends infer U extends X ? U : never; let c: typeof ns.entity; let d: import(\"m\").T<U>; let e: typeof import(\"m\");".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let types = variable_types(&source);
    assert_eq!(
        source.arena.node(types[0]).kind,
        SyntaxKind::ConditionalType
    );
    let NodeData::ConditionalType(conditional) = &source.arena.node(types[1]).data() else {
        panic!("expected conditional type");
    };
    let NodeData::InferType(infer) = &source
        .arena
        .node(conditional.extends_type.expect("extends type"))
        .data()
    else {
        panic!("expected infer type");
    };
    let NodeData::TypeParameter(infer_parameter) = &source
        .arena
        .node(infer.type_parameter.expect("type parameter"))
        .data()
    else {
        panic!("expected type parameter");
    };
    assert!(infer_parameter.constraint.is_some());

    let NodeData::TypeQuery(query) = &source.arena.node(types[2]).data() else {
        panic!("expected type query");
    };
    assert_eq!(
        source.arena.node(query.expr_name.expect("expr name")).kind,
        SyntaxKind::QualifiedName
    );

    let NodeData::ImportType(import_type) = &source.arena.node(types[3]).data() else {
        panic!("expected import type");
    };
    assert!(import_type.qualifier.is_some());
    assert!(import_type.type_arguments.is_some());
    assert_eq!(source.arena.node(types[4]).kind, SyntaxKind::ImportType);
}

#[test]
fn parse_mapped_and_template_literal_types() {
    let source = parse_source_file(
        "a.ts".into(),
        "let m: { readonly [K in keyof T as `get${K}`]?: T[K]; }; let t: `a${T}b`;".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let types = variable_types(&source);
    let NodeData::MappedType(mapped) = &source.arena.node(types[0]).data() else {
        panic!("expected mapped type");
    };
    assert!(mapped.readonly_token.is_some());
    assert!(mapped.name_type.is_some());
    assert!(mapped.question_token.is_some());
    assert_eq!(
        source.arena.node(mapped.r#type.expect("type")).kind,
        SyntaxKind::IndexedAccessType
    );

    let NodeData::TemplateLiteralType(template) = &source.arena.node(types[1]).data() else {
        panic!("expected template literal type");
    };
    let spans = source
        .arena
        .node_array(template.template_spans.expect("spans"));
    assert_eq!(spans.nodes.len(), 1);
    assert_eq!(
        source.arena.node(spans.nodes[0]).kind,
        SyntaxKind::TemplateLiteralTypeSpan
    );
}

#[test]
fn parse_type_predicates_in_return_types() {
    let source = parse_source_file(
        "a.ts".into(),
        "const f = function (x): x is string { return true; }; const g = function (x): asserts x is string {}; let h: { isC(): this is C; };".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));

    let function_return_type = |statement: NodeId| {
        let NodeData::VariableStatement(data) = &source.arena.node(statement).data() else {
            panic!("expected variable statement");
        };
        let list = source
            .arena
            .node(data.declaration_list.expect("list"))
            .data()
            .as_variable_declaration_list()
            .expect("declaration list");
        let declarations = source
            .arena
            .node_array(list.declarations.expect("declarations"));
        let declaration = source
            .arena
            .node(declarations.nodes[0])
            .data()
            .as_variable_declaration()
            .expect("variable declaration");
        let NodeData::FunctionExpression(function) = &source
            .arena
            .node(declaration.initializer.expect("initializer"))
            .data()
        else {
            panic!("expected function expression");
        };
        function.r#type.expect("return type")
    };

    let predicate = function_return_type(statements.nodes[0]);
    let NodeData::TypePredicate(data) = &source.arena.node(predicate).data() else {
        panic!("expected type predicate");
    };
    assert!(data.asserts_modifier.is_none());

    let asserts_predicate = function_return_type(statements.nodes[1]);
    let NodeData::TypePredicate(asserts_data) = &source.arena.node(asserts_predicate).data() else {
        panic!("expected asserts predicate");
    };
    assert!(asserts_data.asserts_modifier.is_some());

    let NodeData::VariableStatement(h_statement) = &source.arena.node(statements.nodes[2]).data()
    else {
        panic!("expected variable statement");
    };
    let h_list = source
        .arena
        .node(h_statement.declaration_list.expect("list"))
        .data()
        .as_variable_declaration_list()
        .expect("declaration list");
    let h_declarations = source
        .arena
        .node_array(h_list.declarations.expect("declarations"));
    let h_type = source
        .arena
        .node(h_declarations.nodes[0])
        .data()
        .as_variable_declaration()
        .expect("variable declaration")
        .r#type
        .expect("type annotation");
    let NodeData::TypeLiteral(literal) = &source.arena.node(h_type).data() else {
        panic!("expected type literal");
    };
    let members = source.arena.node_array(literal.members.expect("members"));
    let NodeData::MethodSignature(method) = &source.arena.node(members.nodes[0]).data() else {
        panic!("expected method signature");
    };
    let NodeData::TypePredicate(this_predicate) = &source
        .arena
        .node(method.r#type.expect("return type"))
        .data()
    else {
        panic!("expected this predicate");
    };
    assert_eq!(
        source
            .arena
            .node(this_predicate.parameter_name.expect("parameter name"))
            .kind,
        SyntaxKind::ThisType
    );
}

#[test]
fn parse_generic_arrow_type_assertion_and_object_accessors() {
    let source = parse_source_file(
        "a.ts".into(),
        "const f = <T>(x: T): T => x; const v = <Foo<string>>bar; const o = { get x() { return 1; }, set x(v) {}, async m<T>(a: T) { return a; } };".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    let statements = source
        .arena
        .node_array(root.statements.expect("statements"));

    let initializer = |statement: NodeId| {
        let NodeData::VariableStatement(data) = &source.arena.node(statement).data() else {
            panic!("expected variable statement");
        };
        let list = source
            .arena
            .node(data.declaration_list.expect("list"))
            .data()
            .as_variable_declaration_list()
            .expect("declaration list");
        let declarations = source
            .arena
            .node_array(list.declarations.expect("declarations"));
        source
            .arena
            .node(declarations.nodes[0])
            .data()
            .as_variable_declaration()
            .expect("variable declaration")
            .initializer
            .expect("initializer")
    };

    let NodeData::ArrowFunction(arrow) =
        &source.arena.node(initializer(statements.nodes[0])).data()
    else {
        panic!("expected arrow function");
    };
    assert!(arrow.type_parameters.is_some());
    assert!(arrow.r#type.is_some());

    let NodeData::TypeAssertionExpression(assertion) =
        &source.arena.node(initializer(statements.nodes[1])).data()
    else {
        panic!("expected type assertion");
    };
    let NodeData::TypeReference(assertion_type) = &source
        .arena
        .node(assertion.r#type.expect("assertion type"))
        .data()
    else {
        panic!("expected type reference");
    };
    assert!(assertion_type.type_arguments.is_some());

    let NodeData::ObjectLiteralExpression(object) =
        &source.arena.node(initializer(statements.nodes[2])).data()
    else {
        panic!("expected object literal");
    };
    let properties = source
        .arena
        .node_array(object.properties.expect("properties"));
    let kinds: Vec<SyntaxKind> = properties
        .nodes
        .iter()
        .map(|&property| source.arena.node(property).kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            SyntaxKind::GetAccessor,
            SyntaxKind::SetAccessor,
            SyntaxKind::MethodDeclaration,
        ]
    );
    let NodeData::MethodDeclaration(method) = &source.arena.node(properties.nodes[2]).data() else {
        panic!("expected method declaration");
    };
    assert!(method.modifiers.is_some());
    assert!(method.type_parameters.is_some());
}

#[test]
fn union_function_type_error_and_type_expected_recovery() {
    let source = parse_source_file(
        "a.ts".into(),
        "let x: A | () => void; let y: ;".to_owned(),
        ParseOptions::default(),
        None,
    );

    let codes: Vec<u32> = source
        .parse_diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code())
        .collect();
    assert_eq!(
        codes,
        vec![
            gen::Function_type_notation_must_be_parenthesized_when_used_in_a_union_type.code,
            gen::Type_expected.code,
        ]
    );

    let types = variable_types(&source);
    let NodeData::UnionType(union) = &source.arena.node(types[0]).data() else {
        panic!("expected union type");
    };
    let members = source.arena.node_array(union.types.expect("types"));
    assert_eq!(
        source.arena.node(members.nodes[1]).kind,
        SyntaxKind::FunctionType
    );
}

fn statement_kinds(source: &SourceFile) -> Vec<SyntaxKind> {
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    source
        .arena
        .node_array(root.statements.expect("statements"))
        .nodes
        .iter()
        .map(|&statement| source.arena.node(statement).kind)
        .collect()
}

fn statement_nodes(source: &SourceFile) -> Vec<NodeId> {
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file root");
    source
        .arena
        .node_array(root.statements.expect("statements"))
        .nodes
        .to_vec()
}

#[test]
fn parse_class_declaration_shapes() {
    let source = parse_source_file(
        "a.ts".into(),
        "@dec export abstract class C<T> extends B<T> implements I, J {\n  constructor(private readonly x: number) { super(); }\n  static { C.count = 0; }\n  #secret = 1;\n  declare readonly f: string;\n  get p(): number { return 1; }\n  set p(v) {}\n  static async *m<U>(u: U): Promise<U> { return u; }\n  [k: string]: any;\n  ;\n}".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
    let statements = statement_nodes(&source);
    let NodeData::ClassDeclaration(class) = &source.arena.node(statements[0]).data() else {
        panic!("expected class declaration");
    };
    assert!(class.modifiers.is_some());
    assert!(class.type_parameters.is_some());
    let heritage = source
        .arena
        .node_array(class.heritage_clauses.expect("heritage clauses"));
    assert_eq!(heritage.nodes.len(), 2);
    let modifier_kinds: Vec<SyntaxKind> = source
        .arena
        .node_array(class.modifiers.expect("modifiers"))
        .nodes
        .iter()
        .map(|&modifier| source.arena.node(modifier).kind)
        .collect();
    assert_eq!(
        modifier_kinds,
        vec![
            SyntaxKind::Decorator,
            SyntaxKind::ExportKeyword,
            SyntaxKind::AbstractKeyword,
        ]
    );
    let member_kinds: Vec<SyntaxKind> = source
        .arena
        .node_array(class.members.expect("members"))
        .nodes
        .iter()
        .map(|&member| source.arena.node(member).kind)
        .collect();
    assert_eq!(
        member_kinds,
        vec![
            SyntaxKind::Constructor,
            SyntaxKind::ClassStaticBlockDeclaration,
            SyntaxKind::PropertyDeclaration,
            SyntaxKind::PropertyDeclaration,
            SyntaxKind::GetAccessor,
            SyntaxKind::SetAccessor,
            SyntaxKind::MethodDeclaration,
            SyntaxKind::IndexSignature,
            SyntaxKind::SemicolonClassElement,
        ]
    );
}

#[test]
fn parse_interface_type_alias_and_enum() {
    let source = parse_source_file(
        "a.ts".into(),
        "interface I<T> extends A, B<T> { a: string; }\ntype Alias<T> = T | null;\ntype Str = intrinsic;\nconst enum E { A, B = 2, \"c\" = 3 }".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
    assert_eq!(
        statement_kinds(&source),
        vec![
            SyntaxKind::InterfaceDeclaration,
            SyntaxKind::TypeAliasDeclaration,
            SyntaxKind::TypeAliasDeclaration,
            SyntaxKind::EnumDeclaration,
        ]
    );
    let statements = statement_nodes(&source);
    let NodeData::TypeAliasDeclaration(intrinsic_alias) = &source.arena.node(statements[2]).data()
    else {
        panic!("expected type alias");
    };
    assert_eq!(
        source
            .arena
            .node(intrinsic_alias.r#type.expect("type"))
            .kind,
        SyntaxKind::IntrinsicKeyword
    );
    let NodeData::EnumDeclaration(enum_declaration) = &source.arena.node(statements[3]).data()
    else {
        panic!("expected enum declaration");
    };
    assert!(enum_declaration.modifiers.is_some());
    assert_eq!(
        source
            .arena
            .node_array(enum_declaration.members.expect("members"))
            .nodes
            .len(),
        3
    );
}

#[test]
fn parse_namespace_and_ambient_modules() {
    let source = parse_source_file(
        "a.ts".into(),
        "namespace a.b { export const x = 1; }\ndeclare module \"m\" { let y: number; }\ndeclare global { interface Window {} }\nmodule Simple { }".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
    let statements = statement_nodes(&source);
    assert_eq!(
        statement_kinds(&source),
        vec![
            SyntaxKind::ModuleDeclaration,
            SyntaxKind::ModuleDeclaration,
            SyntaxKind::ModuleDeclaration,
            SyntaxKind::ModuleDeclaration,
        ]
    );
    // namespace a.b desugars into a nested module declaration.
    let NodeData::ModuleDeclaration(outer) = &source.arena.node(statements[0]).data() else {
        panic!("expected module declaration");
    };
    let body = outer.body.expect("body");
    assert_eq!(source.arena.node(body).kind, SyntaxKind::ModuleDeclaration);
    assert!(
        NodeFlags::from_bits(source.arena.node(body).flags).contains(NodeFlags::NESTED_NAMESPACE)
    );
    let NodeData::ModuleDeclaration(global) = &source.arena.node(statements[2]).data() else {
        panic!("expected global augmentation");
    };
    assert!(NodeFlags::from_bits(source.arena.node(statements[2]).flags)
        .contains(NodeFlags::GLOBAL_AUGMENTATION));
    assert!(global.body.is_some());
}

#[test]
fn an_ambient_module_declaration_parses_its_import_attributes_type_like_tsgo() {
    // tsgo parseAmbientExternalModuleDeclaration (parser.go:2218-2244):
    // after the name of an ambient module, not `global`, `with` starts the
    // import attributes type literal, a child between the name and the
    // body.
    let source = parse_source_file(
        "a.d.ts".into(),
        "declare module \"*.x\" with { type: \"css\" } {}\ndeclare module \"*.y\" with { type: \"text\" };\n"
            .to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
    let statements = statement_nodes(&source);
    for (&statement, has_body) in statements.iter().zip([true, false]) {
        let node = source.arena.node(statement);
        let NodeData::ModuleDeclaration(module) = &node.data() else {
            panic!("expected module declaration");
        };
        let attributes = module.attributes.expect("import attributes type");
        let NodeData::TypeLiteral(literal) = &source.arena.node(attributes).data() else {
            panic!("expected a type literal");
        };
        let members = literal.members.expect("members");
        assert_eq!(source.arena.node_array(members).nodes.len(), 1);
        assert_eq!(module.body.is_some(), has_body);
        let mut children = Vec::new();
        for_each_child(&source.arena, node, |child| {
            children.push(child);
            false
        });
        let modifiers = module.modifiers.expect("declare modifier");
        let mut expected = source.arena.node_array(modifiers).nodes.to_vec();
        expected.extend(
            [module.name, module.attributes, module.body]
                .into_iter()
                .flatten(),
        );
        assert_eq!(children, expected);
    }
}

#[test]
fn parse_import_and_export_forms() {
    let source = parse_source_file(
        "a.ts".into(),
        "import d, { e as f, type g } from \"m\";\nimport * as ns from \"m\";\nimport type { A } from \"m\";\nimport eq = require(\"m\");\nexport * as everything from \"m\";\nexport { a as b };\nexport default 42;\nexport = eq;\nexport as namespace NS;\nimport \"side-effect\";".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(
        source.parse_diagnostics.is_empty(),
        "{:?}",
        source.parse_diagnostics
    );
    assert_eq!(
        statement_kinds(&source),
        vec![
            SyntaxKind::ImportDeclaration,
            SyntaxKind::ImportDeclaration,
            SyntaxKind::ImportDeclaration,
            SyntaxKind::ImportEqualsDeclaration,
            SyntaxKind::ExportDeclaration,
            SyntaxKind::ExportDeclaration,
            SyntaxKind::ExportAssignment,
            SyntaxKind::ExportAssignment,
            SyntaxKind::NamespaceExportDeclaration,
            SyntaxKind::ImportDeclaration,
        ]
    );
    let statements = statement_nodes(&source);
    let NodeData::ImportDeclaration(first) = &source.arena.node(statements[0]).data() else {
        panic!("expected import declaration");
    };
    let NodeData::ImportClause(clause) = &source
        .arena
        .node(first.import_clause.expect("import clause"))
        .data()
    else {
        panic!("expected import clause");
    };
    assert!(clause.name.is_some());
    let NodeData::NamedImports(named) = &source
        .arena
        .node(clause.named_bindings.expect("named bindings"))
        .data()
    else {
        panic!("expected named imports");
    };
    assert_eq!(
        source
            .arena
            .node_array(named.elements.expect("elements"))
            .nodes
            .len(),
        2
    );
    let NodeData::ImportEqualsDeclaration(equals) = &source.arena.node(statements[3]).data() else {
        panic!("expected import equals");
    };
    assert_eq!(
        source
            .arena
            .node(equals.module_reference.expect("module reference"))
            .kind,
        SyntaxKind::ExternalModuleReference
    );
    let NodeData::ImportDeclaration(side_effect) = &source.arena.node(statements[9]).data() else {
        panic!("expected side-effect import");
    };
    assert!(side_effect.import_clause.is_none());
}

#[test]
fn exported_internal_import_equals_is_an_external_module_indicator() {
    let exported = parse_source_file(
        "exported.ts".into(),
        "export import value = ns.value;".to_owned(),
        ParseOptions::default(),
        None,
    );
    let exported_statement = statement_nodes(&exported)[0];
    assert_eq!(exported.external_module_indicator, Some(exported_statement));
    assert_eq!(
        exported.arena.node(exported_statement).kind,
        SyntaxKind::ImportEqualsDeclaration
    );

    let internal = parse_source_file(
        "internal.ts".into(),
        "import value = ns.value;".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert_eq!(internal.external_module_indicator, None);
}

#[test]
fn legacy_module_call_import_equals_recovers_as_internal_reference() {
    let source = parse_source_file(
        "a.ts".into(),
        "import rect = module(\"rect\"); var bar = new rect.Rect();".to_owned(),
        ParseOptions::default(),
        None,
    );
    let statements = statement_nodes(&source);
    assert_eq!(
        statements
            .iter()
            .map(|&node| source.arena.node(node).kind)
            .collect::<Vec<_>>(),
        [
            SyntaxKind::ImportEqualsDeclaration,
            SyntaxKind::ExpressionStatement,
            SyntaxKind::VariableStatement,
        ]
    );
    let NodeData::ImportEqualsDeclaration(import) = &source.arena.node(statements[0]).data() else {
        unreachable!()
    };
    let reference = import.module_reference.expect("module reference");
    let NodeData::Identifier(identifier) = &source.arena.node(reference).data() else {
        panic!("expected recovered identifier module reference")
    };
    assert_eq!(identifier.escaped_text, "module");
    assert_eq!(source.parse_diagnostics.len(), 1);
}

#[test]
fn triple_slash_resolution_mode_diagnostic_uses_the_value_span() {
    // tsgo: a.ts(1,45) and a.ts(2,45) TS1453, the empty value included.
    let source = parse_source_file(
        "/index.ts".into(),
        "/// <reference types=\"pkg\" resolution-mode=\"esm\"/>\n/// <reference types=\"pkg\" resolution-mode=\"\"/>\nexport {};".to_owned(),
        ParseOptions::default(),
        None,
    );
    let spans = source
        .parse_diagnostics
        .iter()
        .map(|diagnostic| (diagnostic.code(), diagnostic.start, diagnostic.length))
        .collect::<Vec<_>>();
    let code = gen::resolution_mode_should_be_either_require_or_import.code;
    assert_eq!(
        spans,
        [(code, Some(44), Some(3)), (code, Some(95), Some(0))]
    );
    assert_eq!(source.type_reference_directives.len(), 2);
    let reference = &source.type_reference_directives[0];
    assert_eq!(reference.file_name, "pkg");
    assert_eq!(reference.pos, 22);
    assert_eq!(reference.end, 25);
    assert_eq!(reference.resolution_mode, None);
}

#[test]
fn triple_slash_reference_spans_are_utf16_offsets() {
    let source = parse_source_file(
        "/index.ts".into(),
        "/// <reference types=\"😀pkg\" resolution-mode=\"esm\"/>\nexport {};".to_owned(),
        ParseOptions::default(),
        None,
    );

    // TS1453 spans the `resolution-mode` value (tsgo parseResolutionMode).
    assert_eq!(source.parse_diagnostics.len(), 1);
    assert_eq!(source.parse_diagnostics[0].start, Some(46));
    assert_eq!(source.parse_diagnostics[0].length, Some(3));
    let reference = &source.type_reference_directives[0];
    assert_eq!(reference.file_name, "😀pkg");
    assert_eq!(reference.pos, 22);
    assert_eq!(reference.end, 27);
}

#[test]
fn triple_slash_type_references_retain_exact_spelling_span_mode_and_order() {
    let source = parse_source_file(
        "/index.ts".into(),
        concat!(
            "/// <reference types=\"JqUeRy\" />\n",
            "/// <reference types='@scope/pkg' resolution-mode='import'/>\n",
            "/// <reference types=\"required\" resolution-mode=\"require\"/>\n",
            "export {};",
        )
        .to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(source.parse_diagnostics.is_empty());
    assert_eq!(source.type_reference_directives.len(), 3);
    assert_eq!(source.type_reference_directives[0].file_name, "JqUeRy");
    assert_eq!(source.type_reference_directives[0].pos, 22);
    assert_eq!(source.type_reference_directives[0].end, 28);
    assert_eq!(source.type_reference_directives[0].resolution_mode, None);
    assert_eq!(
        source.type_reference_directives[1].resolution_mode,
        Some(TypeReferenceDirectiveResolutionMode::Import)
    );
    assert_eq!(
        source.type_reference_directives[2].resolution_mode,
        Some(TypeReferenceDirectiveResolutionMode::Require)
    );
}

#[test]
fn triple_slash_path_type_and_lib_references_share_upstream_precedence() {
    let text = concat!(
        "/// <reference path=\"./first.ts\" preserve=\"true\" />\n",
        "/// <reference lib='es2023' />\n",
        "/// <reference path='ignored.ts' lib='dom' />\n",
        "/// <reference path='ignored-again.ts' lib='ignored' types='pkg' />\n",
        "/// <reference no-default-lib='true' path='also-ignored.ts' />\n",
        "export {};",
    );
    let source = parse_source_file(
        "/index.ts".into(),
        text.to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    assert_eq!(source.referenced_files.len(), 1);
    assert_eq!(source.referenced_files[0].file_name, "./first.ts");
    assert_eq!(source.referenced_files[0].pos, 21);
    assert_eq!(source.referenced_files[0].end, 31);
    assert!(source.referenced_files[0].preserve);

    assert_eq!(source.lib_reference_directives.len(), 2);
    assert_eq!(source.lib_reference_directives[0].file_name, "es2023");
    assert_eq!(source.lib_reference_directives[1].file_name, "dom");
    assert!(!source.lib_reference_directives[0].preserve);

    assert_eq!(source.type_reference_directives.len(), 1);
    assert_eq!(source.type_reference_directives[0].file_name, "pkg");
    assert!(!source.type_reference_directives[0].preserve);
}

#[test]
fn malformed_triple_slash_reference_reports_the_complete_comment_span() {
    let comment = "/// <reference resolution-mode=\"import\" />";
    let source = parse_source_file(
        "/index.ts".into(),
        format!("{comment}\nexport {{}};"),
        ParseOptions::default(),
        None,
    );

    assert_eq!(source.parse_diagnostics.len(), 1);
    let diagnostic = &source.parse_diagnostics[0];
    assert_eq!(
        diagnostic.code(),
        gen::Invalid_reference_directive_syntax.code
    );
    assert_eq!(diagnostic.start, Some(0));
    assert_eq!(diagnostic.length, Some(comment.len() as u32));
    assert!(source.referenced_files.is_empty());
    assert!(source.type_reference_directives.is_empty());
    assert!(source.lib_reference_directives.is_empty());
}

#[test]
fn triple_slash_attributes_use_javascript_whitespace_boundaries() {
    let source = parse_source_file(
        "/index.ts".into(),
        concat!(
            "/// <reference\u{FEFF}path\u{FEFF}=\u{FEFF}\"./dependency.ts\" />\n",
            "/// <reference\u{0085}path=\"ignored.ts\" />\n",
            "export {};",
        )
        .to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    assert_eq!(source.referenced_files.len(), 1);
    assert_eq!(source.referenced_files[0].file_name, "./dependency.ts");
}

#[test]
fn malformed_pragma_attribute_does_not_hide_a_later_valid_duplicate() {
    let source = parse_source_file(
        "/index.ts".into(),
        "/// <reference types=\"broken types='good' />\nexport {};".to_owned(),
        ParseOptions::default(),
        None,
    );

    assert!(source.parse_diagnostics.is_empty());
    assert_eq!(source.type_reference_directives.len(), 1);
    assert_eq!(source.type_reference_directives[0].file_name, "good");
}

#[test]
fn jsx_runtime_pragmas_are_limited_to_recognized_leading_multiline_comments() {
    let source = parse_source_file(
        "/index.tsx".into(),
        concat!(
            "/** @jsxImportSource preact */\n",
            "/*\n * @jsxRuntime automatic\n */\n",
            "const value = 1;",
        )
        .to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(source.has_jsx_import_source_pragma);
    assert_eq!(source.jsx_import_source_pragma.as_deref(), Some("preact"));
    assert!(source.has_jsx_runtime_pragma);
    assert_eq!(source.jsx_runtime_pragma.as_deref(), Some("automatic"));

    let final_pragma = parse_source_file(
        "/final.tsx".into(),
        concat!(
            "/** @jsxRuntime classic */\n",
            "/** @jsxImportSource @emotion/react */\n",
            "/** @jsxRuntime automatic */\n",
            "/** @jsxRuntime */\n",
            "const value = 1;",
        )
        .to_owned(),
        ParseOptions::default(),
        None,
    );
    assert_eq!(
        final_pragma.jsx_import_source_pragma.as_deref(),
        Some("@emotion/react")
    );
    assert_eq!(
        final_pragma.jsx_runtime_pragma.as_deref(),
        Some("automatic")
    );

    for text in [
        "// @jsxRuntime automatic\nconst value = 1;",
        "/* @unknown value @jsxRuntime automatic */\nconst value = 1;",
        "const text = '@jsxRuntime automatic';\n/** @jsxImportSource preact */",
    ] {
        let control = parse_source_file(
            "/control.tsx".into(),
            text.to_owned(),
            ParseOptions::default(),
            None,
        );
        assert!(!control.has_jsx_import_source_pragma, "{text:?}");
        assert!(!control.has_jsx_runtime_pragma, "{text:?}");
    }

    let unknown_consumes_next_line = parse_source_file(
        "/unknown.tsx".into(),
        "/**\n * @unknown\n * @jsxRuntime automatic\n */".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(!unknown_consumes_next_line.has_jsx_import_source_pragma);
    assert!(!unknown_consumes_next_line.has_jsx_runtime_pragma);

    let runtime_consumes_next_line = parse_source_file(
        "/runtime.tsx".into(),
        "/**\n * @jsxRuntime\n * @jsxImportSource preact\n */".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(runtime_consumes_next_line.has_jsx_runtime_pragma);
    assert!(!runtime_consumes_next_line.has_jsx_import_source_pragma);

    let trailing_whitespace = parse_source_file(
        "/trailing.tsx".into(),
        "/**\n * @jsxRuntime   \n */".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(trailing_whitespace.has_jsx_runtime_pragma);

    let unterminated = parse_source_file(
        "/unterminated.tsx".into(),
        "/* @jsxRuntime automatic".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert!(unterminated.has_jsx_runtime_pragma);
    assert!(unterminated
        .parse_diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code() == 1010));
}

#[test]
fn triple_slash_resolution_mode_honors_pragma_precedence_and_leading_scope() {
    for text in [
        "/// <reference types=\"pkg\" resolution-mode=\"import\"/>\nexport {};",
        "/// <reference types=\"pkg\" resolution-mode=\"require\"/>\nexport {};",
        // An empty value is TS1453 in tsgo; see
        // triple_slash_resolution_mode_diagnostic_uses_the_value_span.
        "/// <reference path=\"pkg\" resolution-mode=\"esm\"/>\nexport {};",
        "/// <reference no-default-lib=\"true\" types=\"pkg\" resolution-mode=\"esm\"/>\nexport {};",
        "export {};\n/// <reference types=\"pkg\" resolution-mode=\"esm\"/>",
        "///\u{0085}<reference types=\"pkg\" resolution-mode=\"esm\"/>\nexport {};",
    ] {
        let source = parse_source_file(
            "/index.ts".into(),
            text.to_owned(),
            ParseOptions::default(),
            None,
        );
        assert!(
            source.parse_diagnostics.is_empty(),
            "{text:?}: {:?}",
            source.parse_diagnostics
        );
    }

    let source = parse_source_file(
        "/index.ts".into(),
        "/* leading */\n/// <REFERENCE TYPES='pkg' RESOLUTION-MODE='esm'/>\nexport {};".to_owned(),
        ParseOptions::default(),
        None,
    );
    assert_eq!(source.parse_diagnostics.len(), 1);
    assert_eq!(source.parse_diagnostics[0].code(), 1453);

    for text in [
        "///\u{FEFF}<reference types=\"pkg\" resolution-mode=\"esm\"/>\nexport {};",
        "\u{200B}/// <reference types=\"pkg\" resolution-mode=\"esm\"/>\nexport {};",
    ] {
        let source = parse_source_file(
            "/index.ts".into(),
            text.to_owned(),
            ParseOptions::default(),
            None,
        );
        assert_eq!(
            source.parse_diagnostics.len(),
            1,
            "{text:?}: {:?}",
            source.parse_diagnostics
        );
        assert_eq!(source.parse_diagnostics[0].code(), 1453);
    }
}

#[test]
fn matched_bracket_error_points_back_to_the_open_token() {
    let text = "if (true { }";
    let source = parse_source_file(
        "a.ts".into(),
        text.to_owned(),
        ParseOptions::default(),
        None,
    );
    let diagnostic = source
        .parse_diagnostics
        .iter()
        .find(|diagnostic| {
            diagnostic.code() == 1005 && diagnostic.message_text() == "')' expected."
        })
        .expect("the missing close parenthesis is reported");
    assert_eq!(diagnostic.related.len(), 1);
    let related = &diagnostic.related[0];
    assert_eq!(related.message.code, 1007);
    assert_eq!(related.start, Some(text.find('(').unwrap() as u32));
    // tsgo: empty at the open token (tsc covered its first character).
    assert_eq!(related.length, Some(0));
    assert_eq!(
        related.message.text,
        "The parser expected to find a ')' to match the '(' token here."
    );
}

#[test]
fn import_attribute_brace_errors_retain_their_exact_open_tokens() {
    for text in [
        "type T = import(\"x\", { with: { type: \"json\" } );",
        "type T = import(\"x\", { \"resolution-mode\": \"require\" });",
        "import value from \"x\" with { type: \"json\";",
    ] {
        let source = parse_source_file(
            "a.ts".into(),
            text.to_owned(),
            ParseOptions::default(),
            None,
        );
        let diagnostic = source
            .parse_diagnostics
            .iter()
            .find(|diagnostic| {
                diagnostic.code() == 1005
                    && matches!(
                        diagnostic.message_text().as_str(),
                        Some("'}' expected." | "'with' expected.")
                    )
            })
            .expect("the malformed attribute object is reported");
        assert_eq!(diagnostic.related.len(), 1, "{text:?}");
        let related = &diagnostic.related[0];
        assert_eq!(related.message.code, 1007);
        assert_eq!(
            related.start,
            Some(text.find('{').unwrap() as u32),
            "{text:?}"
        );
        assert_eq!(related.length, Some(0));
        assert_eq!(
            related.message.text,
            "The parser expected to find a '}' to match the '{' token here."
        );
    }
}

#[test]
fn missing_semicolon_reports_spelling_suggestions() {
    let source = parse_source_file(
        "a.ts".into(),
        "interfaz Foo {}\nvar x = 1;\nnamespacefoo Bar {}".to_owned(),
        ParseOptions::default(),
        None,
    );

    let codes: Vec<u32> = source
        .parse_diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code())
        .collect();
    // `interfaz` levenshteins to `interface`; `namespacefoo` splits into
    // `namespace foo` via the space suggestion.
    assert!(
        codes
            .iter()
            .filter(|&&code| code == gen::Unknown_keyword_or_identifier_Did_you_mean_0.code)
            .count()
            >= 2,
        "{:?}",
        source.parse_diagnostics
    );
}

#[test]
fn jsdoc_tag_search_observes_each_name_and_terminator() {
    let tags = ["see", "link", "linkcode", "linkplain"];
    for tag in tags {
        for end in ["", " ", "\t", "\n", "\r", "}", "*"] {
            let text = format!("/** @linkMore café @@@{tag}{end}");
            assert!(comment_has_jsdoc_tag(&text, &tags), "{text:?}");
        }
    }
    for text in [
        "@",
        "@link-more",
        "@see!",
        "@linkcodeX",
        "@linkplain:",
        "@link\u{a0}",
        "@Link",
    ] {
        assert!(!comment_has_jsdoc_tag(text, &tags), "{text:?}");
    }
    assert!(!comment_has_deprecated_tag("@see @deprecatedName"));
    assert!(comment_has_deprecated_tag("@see @deprecated*"));
}

#[test]
fn jsdoc_body_text_keeps_ranges_and_factory_counts() {
    for js in [false, true] {
        for (source, expected, dropped) in [
            ("/** */", None, 0),
            ("/**  \t */", None, 0),
            ("/**\n\n*/", None, 1),
            ("/** word*/", Some("word"), 1),
        ] {
            let mut parser = Parser::new("body".into(), source, LanguageVariant::Standard, js);
            let doc = jsdoc::parse_jsdoc_comment(&mut parser, 0, source.len(), NodeFlags::NONE);
            let node = parser.arena.node(doc.node);
            assert_eq!((node.pos, node.end), (0, source.len() as u32));
            let data = node.as_js_doc().unwrap();
            assert!(data.tags.is_none());
            let actual = data.comment.map(|comment| {
                let crate::JSDocComment::Text {
                    text,
                    pos,
                    end,
                    text_end,
                } = comment
                else {
                    panic!("expected a plain comment")
                };
                assert_eq!(
                    (pos, end, text_end),
                    (0, source.len() as u32 - 2, source.len() as u32 - 2)
                );
                parser.arena.text_utf8(text)
            });
            assert_eq!(actual, expected);
            assert_eq!(parser.arena.factory_node_count(), 1 + dropped, "{source:?}");
            assert!(parser.parse_diagnostics.is_empty() && parser.js_doc_diagnostics.is_empty());
        }
        let source = "/** before {@link A} after  */";
        let mut parser = Parser::new("body".into(), source, LanguageVariant::Standard, js);
        let doc = jsdoc::parse_jsdoc_comment(&mut parser, 0, source.len(), NodeFlags::NONE);
        let data = parser.arena.node(doc.node).as_js_doc().unwrap();
        let parts = parser
            .arena
            .node_array(data.comment.unwrap().nodes().unwrap());
        let [first, link, last] = *parts.nodes else {
            panic!("three comment parts")
        };
        let text = |id| {
            parser
                .arena
                .text_utf8(parser.arena.node(id).as_js_doc_text().unwrap().text)
        };
        assert_eq!((text(first), text(last)), ("before ", " after"));
        assert_eq!(parser.arena.node(link).kind, SyntaxKind::JSDocLink);
        assert_eq!((parts.pos, parts.end), (0, source.len() as u32 - 2));
        let ranges = [first, link, last].map(|id| {
            let node = parser.arena.node(id);
            (node.pos, node.end)
        });
        assert_eq!(ranges, [(0, 11), (11, 20), (20, 28)]);
        assert_eq!(
            (parser.arena.len(), parser.arena.factory_node_count()),
            (5, 5)
        );
        assert!(parser.parse_diagnostics.is_empty() && parser.js_doc_diagnostics.is_empty());
    }
}

#[test]
fn jsdoc_trimmed_tag_text_keeps_parts_and_factory_counts() {
    for (source, expected, counts) in [
        (
            "/** @param x first\n * second\u{a0} */",
            Some("first\nsecond"),
            (4, 5),
        ),
        ("/** @param x  \u{a0} */", None, (4, 4)),
        (
            "/** @param x see {@link X} more\u{feff} */",
            Some(" more"),
            (8, 8),
        ),
    ] {
        let mut parser = Parser::new("tag.js".into(), source, LanguageVariant::Jsx, true);
        let doc = jsdoc::parse_jsdoc_comment(&mut parser, 0, source.len(), NodeFlags::NONE);
        let tags = parser
            .arena
            .node(doc.node)
            .as_js_doc()
            .unwrap()
            .tags
            .unwrap();
        let [tag] = *parser.arena.node_array(tags).nodes else {
            panic!("one tag")
        };
        let tag = parser.arena.node(tag);
        assert_eq!(
            (tag.pos, tag.end),
            (source.find('@').unwrap() as u32, source.len() as u32 - 2)
        );
        let comment = tag.as_js_doc_parameter_tag().unwrap().comment;
        let text = comment.map(|comment| match comment {
            crate::JSDocComment::Text {
                text,
                pos,
                end,
                text_end,
            } => {
                assert_eq!(pos as usize, source.find("first").unwrap());
                assert_eq!((end, text_end), (tag.end, tag.end));
                parser.arena.text_utf8(text)
            }
            crate::JSDocComment::Nodes(id) => {
                let parts = parser.arena.node_array(id);
                let [first, link, last] = *parts.nodes else {
                    panic!("three tag parts")
                };
                assert_eq!(
                    parser
                        .arena
                        .text_utf8(parser.arena.node(first).as_js_doc_text().unwrap().text),
                    "see "
                );
                assert_eq!(parser.arena.node(link).kind, SyntaxKind::JSDocLink);
                let ranges = [first, link, last].map(|id| {
                    let node = parser.arena.node(id);
                    (node.pos, node.end)
                });
                assert_eq!(ranges, [(13, 17), (17, 26), (26, 35)]);
                let last = parser.arena.node(last);
                assert_eq!(last.end, tag.end);
                parser.arena.text_utf8(last.as_js_doc_text().unwrap().text)
            }
        });
        assert_eq!(text, expected);
        assert_eq!(
            (parser.arena.len(), parser.arena.factory_node_count()),
            counts
        );
        assert!(parser.js_doc_diagnostics.is_empty() && parser.parse_diagnostics.is_empty());
    }
}

#[test]
fn jsdoc_overlapping_parts_and_tags_keep_array_order_and_reuse_root_scratch() {
    let text = concat!(
        "/** root {@link Root} tail\n",
        " * @param {Object} options param {@link Option} done\n",
        " * @param {string} options.name nested {@link Name} done\n",
        " * @returns {number} value {@link Value} done\n",
        " */",
    );
    let mut parser = Parser::new("a.js".into(), text, LanguageVariant::Jsx, true);
    let outer = parser.start_node_list();
    let retained = parser.create_missing_node(SyntaxKind::Identifier, false, None, &[]);
    parser.node_stack.push(retained);
    let mut capacity = 0;
    for iteration in 0..2 {
        let parsed = jsdoc::parse_jsdoc_comment(&mut parser, 0, text.len(), NodeFlags::NONE);
        assert_eq!(parser.node_stack, [retained]);
        #[cfg(debug_assertions)]
        assert_eq!(parser.node_list_marks, [outer]);
        assert!(parser.jsdoc_tags.is_empty());
        if iteration == 0 {
            capacity = parser.jsdoc_tags.capacity();
            assert!(capacity >= 2);
        } else {
            assert_eq!(parser.jsdoc_tags.capacity(), capacity);
        }
        let doc = parser.arena.node(parsed.node).data().as_js_doc().unwrap();
        let Some(crate::JSDocComment::Nodes(parts)) = doc.comment else {
            panic!("root comment parts");
        };
        let tags = doc.tags.unwrap();
        let tag_nodes = parser.arena.node_array(tags).nodes;
        assert_eq!(tag_nodes.len(), 2);
        assert_eq!(
            parser.arena.node(tag_nodes[0]).kind,
            SyntaxKind::JSDocParameterTag
        );
        assert_eq!(
            parser.arena.node(tag_nodes[1]).kind,
            SyntaxKind::JSDocReturnTag
        );
        let kinds: Vec<_> = parser
            .arena
            .node_array(parts)
            .nodes
            .iter()
            .map(|&node| parser.arena.node(node).kind)
            .collect();
        assert_eq!(
            kinds,
            [
                SyntaxKind::JSDocText,
                SyntaxKind::JSDocLink,
                SyntaxKind::JSDocText
            ]
        );
        // Tag comment parts and the synthetic nested-property list precede
        // root comment parts; root tags must still be allocated last.
        assert_eq!(parts.index(), iteration * 6 + 4);
        assert_eq!(tags.index(), iteration * 6 + 5);
        let properties = parser
            .arena
            .node_array(crate::NodeArrayId::new(iteration * 6 + 2));
        assert_eq!((properties.pos, properties.end), (u32::MAX, u32::MAX));
        assert_eq!(properties.nodes.len(), 1);
        assert_eq!(
            parser.arena.node_arrays().len(),
            (iteration as usize + 1) * 6
        );
        assert!(parser.js_doc_diagnostics.is_empty());
    }
    // Both stored roots remain intact after the reusable buffers are cleared.
    assert_eq!(
        parser
            .arena
            .node_array(crate::NodeArrayId::new(4))
            .nodes
            .len(),
        3
    );
    parser.truncate_node_list(outer);
}

#[test]
fn jsdoc_typedef_properties_and_satisfies_are_arena_nodes() {
    let text = "/**\r\n\
                * 😀 description\r\n\
                * @typedef {Object} Required\r\n\
                * @property {number} required\r\n\
                */\r\n\
                const value = /** @satisfies {Required} */ ({});\r\n";
    let source = parse_source_file(
        "a.js".into(),
        text.to_owned(),
        ParseOptions {
            script_kind: ScriptKind::Js,
            ..ParseOptions::default()
        },
        None,
    );
    let root = source
        .arena
        .node(source.root)
        .data()
        .as_source_file()
        .expect("source file");
    let statement = source
        .arena
        .node_array(root.statements.expect("statements"))
        .nodes[0];
    let doc_array = source
        .arena
        .node(statement)
        .js_doc()
        .expect("statement JSDoc");
    let doc = source.arena.node_array(doc_array).nodes[0];
    assert_eq!(source.arena.node(doc).parent, Some(statement));
    assert!(NodeFlags::from_bits(source.arena.node(doc).flags).contains(NodeFlags::JS_DOC));
    let NodeData::JSDoc(data) = &source.arena.node(doc).data() else {
        panic!("JSDoc root");
    };
    let tags = &source
        .arena
        .node_array(data.tags.expect("JSDoc tags"))
        .nodes;
    assert_eq!(tags.len(), 1);
    let typedef = tags[0];
    let NodeData::JSDocTypedefTag(data) = &source.arena.node(typedef).data() else {
        panic!("typedef tag");
    };
    assert_eq!(source.arena.node(typedef).parent, Some(doc));
    let type_literal = data.type_expression.expect("typedef type literal");
    let NodeData::JSDocTypeLiteral(data) = &source.arena.node(type_literal).data() else {
        panic!("JSDoc type literal");
    };
    let properties = &source
        .arena
        .node_array(data.js_doc_property_tags.expect("properties"))
        .nodes;
    assert_eq!(properties.len(), 1);
    let property = properties[0];
    let property_start = text.find("@property").expect("property");
    let comment_close = text.find("*/").expect("comment close");
    assert_eq!(
        (
            source.arena.node(property).pos as usize,
            source.arena.node(property).end as usize,
            source.arena.node(property).parent,
        ),
        (property_start, comment_close, Some(type_literal))
    );

    let paren = source
        .arena
        .node_ids()
        .find(|&node| {
            source.arena.node(node).kind == SyntaxKind::ParenthesizedExpression
                && source.arena.node(node).js_doc().is_some()
        })
        .expect("inline JSDoc host");
    let inline_doc = source
        .arena
        .node_array(source.arena.node(paren).js_doc().expect("inline docs"))
        .nodes[0];
    let NodeData::JSDoc(inline) = &source.arena.node(inline_doc).data() else {
        panic!("inline JSDoc");
    };
    let satisfies = source
        .arena
        .node_array(inline.tags.expect("inline tag"))
        .nodes[0];
    let NodeData::JSDocSatisfiesTag(satisfies_data) = &source.arena.node(satisfies).data() else {
        panic!("satisfies tag");
    };
    let type_expression = satisfies_data
        .type_expression
        .expect("satisfies type expression");
    let tag_name = satisfies_data.tag_name.expect("tag name");
    let NodeData::JSDocTypeExpression(type_expression_data) =
        &source.arena.node(type_expression).data()
    else {
        panic!("JSDoc type expression");
    };
    let target = type_expression_data.r#type.expect("satisfies target");
    assert!(NodeFlags::from_bits(source.arena.node(target).flags).contains(NodeFlags::JS_DOC));
    assert_eq!(
        &text[source.arena.node(tag_name).pos as usize..source.arena.node(tag_name).end as usize],
        "satisfies"
    );
    assert_eq!(source.arena.node(satisfies).parent, Some(inline_doc));
    assert_eq!(source.arena.node(inline_doc).parent, Some(paren));
}

#[test]
fn no_jsdoc_source_allocates_no_jsdoc_nodes_or_attachments() {
    let mut text = String::new();
    for index in 0..512 {
        use std::fmt::Write;
        writeln!(text, "const value_{index} = {index};").expect("write source");
    }
    let source = parse_source_file(
        "large.js".into(),
        text,
        ParseOptions {
            script_kind: ScriptKind::Js,
            ..ParseOptions::default()
        },
        None,
    );

    assert!(source.arena.nodes().iter().all(|node| {
        node.js_doc().is_none() && !NodeFlags::from_bits(node.flags).contains(NodeFlags::JS_DOC)
    }));
}

#[test]
fn jsdoc_parsing_modes_match_tsc_script_kind_rules() {
    fn parse(
        text: &str,
        javascript_file: bool,
        js_doc_parsing_mode: JSDocParsingMode,
    ) -> SourceFile {
        parse_source_file(
            if javascript_file {
                "a.js".into()
            } else {
                "a.ts".into()
            },
            text.to_owned(),
            ParseOptions {
                script_kind: if javascript_file {
                    crate::ScriptKind::Js
                } else {
                    crate::ScriptKind::Ts
                },
                js_doc_parsing_mode,
                ..ParseOptions::default()
            },
            None,
        )
    }

    fn function_has_jsdoc(source: &SourceFile) -> bool {
        source
            .arena
            .nodes()
            .iter()
            .find(|node| node.kind == SyntaxKind::FunctionDeclaration)
            .is_some_and(|node| node.js_doc().is_some())
    }

    let ordinary = "/** @param {number} x */\nfunction f(x) {}";
    let deprecated = "/** @deprecated use g instead */\nfunction f() {}";
    let see = "/** @SeE f */\nfunction f() {}";
    let link = "/** {@LiNk f} */\nfunction f() {}";

    let all = parse(ordinary, false, JSDocParsingMode::ParseAll);
    assert!(function_has_jsdoc(&all));
    assert_eq!(all.js_doc_parsing_mode, JSDocParsingMode::ParseAll);

    assert!(!function_has_jsdoc(&parse(
        ordinary,
        false,
        JSDocParsingMode::ParseNone,
    )));
    assert!(!function_has_jsdoc(&parse(
        ordinary,
        false,
        JSDocParsingMode::ParseForTypeErrors,
    )));
    assert!(!function_has_jsdoc(&parse(
        ordinary,
        false,
        JSDocParsingMode::ParseForTypeInfo,
    )));
    assert!(function_has_jsdoc(&parse(
        see,
        false,
        JSDocParsingMode::ParseForTypeErrors,
    )));
    assert!(function_has_jsdoc(&parse(
        link,
        false,
        JSDocParsingMode::ParseForTypeErrors,
    )));

    // Both reduced modes still parse all JSDoc in JS/JSX.
    assert!(function_has_jsdoc(&parse(
        ordinary,
        true,
        JSDocParsingMode::ParseForTypeErrors,
    )));
    assert!(function_has_jsdoc(&parse(
        ordinary,
        true,
        JSDocParsingMode::ParseForTypeInfo,
    )));

    let deprecated = parse(deprecated, false, JSDocParsingMode::ParseAll);
    let function = deprecated
        .arena
        .nodes()
        .iter()
        .find(|node| node.kind == SyntaxKind::FunctionDeclaration)
        .expect("function declaration");
    assert!(NodeFlags::from_bits(function.flags).contains(NodeFlags::DEPRECATED));
}

fn parse_js(text: &str) -> SourceFile {
    parse_source_file(
        "a.js".into(),
        text.to_owned(),
        ParseOptions {
            script_kind: ScriptKind::Js,
            ..ParseOptions::default()
        },
        None,
    )
}

fn jsdoc_diagnostic_rows(source: &SourceFile) -> Vec<(u32, u32, u32)> {
    source
        .js_doc_diagnostics
        .iter()
        .map(|diagnostic| {
            (
                diagnostic.code(),
                diagnostic.start.expect("start"),
                diagnostic.length.expect("length"),
            )
        })
        .collect()
}

#[test]
fn jsdoc_type_syntax_follows_tsgo() {
    // tsgo (TypeScript 7.1 at 19dadef8) has no Closure `function(…)` type, no
    // lone `?` unknown type and no `module:` namepath; a prefix `?` or `!`
    // applies to a type operator.
    let text = "/** @type {function(number): number} */ var a;\n\
                /** @type {?} */ var b;\n\
                /** @type {?number} */ var c;\n\
                /** @type {!keyof {x: 1}} */ var d;\n\
                /** @type {module:foo} */ var e;\n";
    let source = parse_js(text);
    let line_start = |line: usize| {
        text.split_inclusive('\n')
            .take(line - 1)
            .map(str::len)
            .sum::<usize>() as u32
    };
    assert_eq!(
        jsdoc_diagnostic_rows(&source),
        [
            (1005, line_start(1) + 19, 1),
            (1110, line_start(2) + 12, 1),
            (1005, line_start(5) + 17, 1),
        ]
    );
    for kind in [
        SyntaxKind::JSDocFunctionType,
        SyntaxKind::JSDocUnknownType,
        SyntaxKind::JSDocNamepathType,
    ] {
        assert!(nodes_of_kind(&source, kind).is_empty(), "{kind:?}");
    }
    let function_name = nodes_of_kind(&source, SyntaxKind::TypeReference)
        .into_iter()
        .filter_map(|reference| match &source.arena.node(reference).data() {
            NodeData::TypeReference(data) => data.type_name,
            _ => None,
        })
        .find(|&name| {
            let node = source.arena.node(name);
            &text[node.pos as usize..node.end as usize] == "function"
        });
    assert!(function_name.is_some());
    let nullable = nodes_of_kind(&source, SyntaxKind::JSDocNullableType);
    let non_nullable = nodes_of_kind(&source, SyntaxKind::JSDocNonNullableType);
    let operand = |id: NodeId| match source.arena.node(id).data() {
        NodeData::JSDocNullableType(data) => data.r#type,
        NodeData::JSDocNonNullableType(data) => data.r#type,
        _ => None,
    };
    let kinds = |ids: Vec<NodeId>| {
        ids.into_iter()
            .map(|id| operand(id).map(|operand| source.arena.node(operand).kind))
            .collect::<Vec<_>>()
    };
    // `{?}` expects a type: its operand is a missing type reference.
    assert_eq!(
        kinds(nullable),
        [
            Some(SyntaxKind::TypeReference),
            Some(SyntaxKind::NumberKeyword)
        ]
    );
    assert_eq!(kinds(non_nullable), [Some(SyntaxKind::TypeOperator)]);
}

#[test]
fn jsdoc_fenced_code_blocks_and_at_signs_follow_tsgo() {
    // tsgo: `@` inside a fenced code block, or before a character that cannot
    // start a tag name, is comment text; `@see` names only an identifier.
    let text = "/**\n\
                \x20* ```\n\
                \x20* @param {string} x\n\
                \x20* ```\n\
                \x20* @1 not a tag\n\
                \x20* @see 123\n\
                \x20* @param {number} y\n\
                \x20*/\n\
                function f(x, y) {}\n";
    let source = parse_js(text);
    assert_eq!(jsdoc_diagnostic_rows(&source), []);
    let function = nodes_of_kind(&source, SyntaxKind::FunctionDeclaration)[0];
    let doc = source
        .arena
        .node_array(source.arena.node(function).js_doc().expect("JSDoc"))
        .nodes[0];
    let NodeData::JSDoc(data) = &source.arena.node(doc).data() else {
        panic!("JSDoc");
    };
    let tags = source.arena.node_array(data.tags.expect("tags")).nodes;
    let summary = tags
        .iter()
        .map(|&tag| match &source.arena.node(tag).data() {
            NodeData::JSDocSeeTag(see) => (SyntaxKind::JSDocSeeTag, see.name.is_some()),
            NodeData::JSDocParameterTag(param) => {
                (SyntaxKind::JSDocParameterTag, param.name.is_some())
            }
            other => panic!("unexpected tag {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        summary,
        [
            (SyntaxKind::JSDocSeeTag, false),
            (SyntaxKind::JSDocParameterTag, true)
        ]
    );
}

#[test]
fn jsdoc_missing_names_report_at_the_current_token() {
    // tsgo parseJSDocIdentifierName reports a missing tag or class name at
    // the current token, here the space after `@` and after `@augments`.
    let text = "/** @ foo */\n\
                var a;\n\
                class D {}\n\
                /** @augments */\n\
                class E extends D {}\n";
    let source = parse_js(text);
    let augments_end = text.find("/** @augments ").expect("augments") + "/** @augments".len();
    assert_eq!(
        jsdoc_diagnostic_rows(&source),
        [(1003, 5, 1), (1003, augments_end as u32, 1)]
    );
}

#[test]
fn misplaced_tokens_report_at_tsgo_spans() {
    // tsgo (7.1 at 19dadef8): a misplaced `#!` is one Unknown token of two
    // characters (scanner.go:912-915), so `/usr/bin` scans after it; a lone
    // backslash is an Invalid character of length 1 (scanInvalidCharacter,
    // 2206-2211); an optional chain after `new A` is TS1209 at `?.`, and the
    // parse goes on (parser.go:5818-5820).
    let rows = |text: &str| {
        parse_source_file(
            "/a.ts".into(),
            text.to_owned(),
            ParseOptions::default(),
            None,
        )
        .parse_diagnostics
        .iter()
        .map(|diagnostic| (diagnostic.code(), diagnostic.start, diagnostic.length))
        .collect::<Vec<_>>()
    };
    let shebang = "var foo = 1;\n#!/usr/bin/env node\n";
    let at = |text: &str, needle: &str| Some(text.find(needle).expect("needle") as u32);
    assert_eq!(
        rows(shebang),
        [
            (
                gen::can_only_be_used_at_the_start_of_a_file.code,
                at(shebang, "#!"),
                Some(2)
            ),
            (gen::_0_expected.code, at(shebang, "node"), Some(4)),
        ]
    );
    assert_eq!(
        rows("\\\n"),
        [(gen::Invalid_character.code, Some(0), Some(1))]
    );
    let chain = "class A { b() {} }\nnew A?.b();\nnew A()?.b();\n";
    assert_eq!(
        rows(chain),
        [(
            gen::Invalid_optional_chain_from_new_expression_Did_you_mean_to_call_0.code,
            at(chain, "?."),
            Some(2),
        )]
    );
}

#[test]
fn merge_conflict_markers_are_reported_trivia_like_tsgo() {
    // tsgo (scanner/scanner.go:2402-2470), rows from tsc-19dadef8: each
    // marker is TS1185 at the start of its line, seven characters wide.
    // `|||||||` and `=======` swallow the text up to the next marker, so the
    // class keeps the first alternative. Markers are trivia, so the tree
    // admits emit.
    let text = "class C {\n<<<<<<< HEAD\n    v = 1;\n||||||| base\n    v = 3;\n=======\n    v = 2;\n>>>>>>> B\n}\n";
    let source = parse_ts(text);
    let rows: Vec<(u32, Option<u32>, Option<u32>)> = source
        .parse_diagnostics
        .iter()
        .map(|diagnostic| (diagnostic.code(), diagnostic.start, diagnostic.length))
        .collect();
    assert_eq!(
        rows,
        [
            (1185, Some(10), Some(7)),
            (1185, Some(34), Some(7)),
            (1185, Some(58), Some(7)),
            (1185, Some(77), Some(7)),
        ]
    );
    assert_eq!(
        nodes_of_kind(&source, SyntaxKind::PropertyDeclaration).len(),
        1
    );
    assert!(source.has_only_literal_recovery());

    // Away from a line start, or with nothing after the seven characters,
    // they are operators.
    let source = parse_ts("let y = 1 <<<<<<< 2;\nlet z = 1;\n=======");
    assert!(source
        .parse_diagnostics
        .iter()
        .all(|diagnostic| diagnostic.code() != 1185));
    assert_eq!(crate::scanner::skip_trivia("<<<<<<< a\nx", 0), 10);
    assert_eq!(
        crate::scanner::skip_trivia("=======\na\n>>>>>>> b\nx", 0),
        20
    );
}

#[test]
fn a_conflict_marker_in_jsx_text_ends_the_children_like_tsgo() {
    // tsgo (scanner/scanner.go:1277-1283): the marker is a token of its own
    // in JSX text, so the element misses its closing tag at that token.
    let source = parse_source_file(
        "a.tsx".into(),
        "const x = <div>\n<<<<<<< HEAD".to_owned(),
        ParseOptions {
            script_kind: crate::ScriptKind::Tsx,
            ..ParseOptions::default()
        },
        None,
    );
    let mut rows: Vec<(u32, Option<u32>, Option<u32>)> = source
        .parse_diagnostics
        .iter()
        .map(|diagnostic| (diagnostic.code(), diagnostic.start, diagnostic.length))
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        [(1005, Some(15), Some(13)), (1185, Some(16), Some(7))]
    );
}

/// A literal text of `source`, owned (string literal and template values may
/// hold lone surrogates).
fn owned_text(source: &SourceFile, id: crate::TextId) -> JsString {
    tsc_types::JsStr::from_canonical_bytes(source.arena.text(id)).to_owned()
}

/// A UTF-8 literal text of `source`, owned.
fn owned_str(source: &SourceFile, id: crate::TextId) -> String {
    source
        .arena
        .text_str(id)
        .expect("a UTF-8 literal text")
        .to_owned()
}

#[test]
fn source_and_cooked_literal_values_keep_exact_utf8_and_wtf8() {
    let source = crate::parse_source_file(
        "str-carry.ts",
        r#"const café = ["plain", "名前😀", "\u0061", "\uD800", ""]; const __raw = `raw`;"#,
        crate::ParseOptions::default(),
        None,
    );
    assert!(source.parse_diagnostics.is_empty());
    let values: Vec<_> = source
        .arena
        .node_ids()
        .filter_map(|node| {
            source.arena.node(node).as_string_literal().map(|data| {
                (
                    source.arena.text(data.text).to_vec(),
                    source.arena.text_str(data.text).map(str::to_owned),
                )
            })
        })
        .collect();
    assert_eq!(
        values,
        [
            (b"plain".to_vec(), Some("plain".to_owned())),
            ("名前😀".as_bytes().to_vec(), Some("名前😀".to_owned())),
            (b"a".to_vec(), Some("a".to_owned())),
            (vec![0xed, 0xa0, 0x80], None),
            (vec![], Some(String::new())),
        ]
    );
}

#[test]
fn expression_continuation_guards_preserve_worker_state_and_recovery() {
    // Both complete continuations and tokens that must remain with the caller.
    // Direct worker calls are the reference for the new entry-only decision.
    for tail in [
        "",
        "; next",
        ", next",
        ")",
        "]",
        "}",
        ": next",
        "? a : b",
        "= next",
        "=> next",
        "+ next",
        "- next",
        "* next",
        "/ next",
        "in next",
        "instanceof next",
        "as T",
        "satisfies T",
        "return next",
        ".name;",
        "?.name;",
        "[key];",
        "?.[key];",
        "(arg, ...rest);",
        "?.(arg);",
        "!;",
        "! .name;",
        "\n!next",
        "<T>;",
        "<T>(arg);",
        "<<T>(arg);",
        "`text`;",
        "`text${value}`;",
        "?.`text`;",
        "?.<T>(arg);",
        "?.;",
        ".;",
        "[;",
        "(;",
        "<;",
        "?.#name;",
        ".name[key](arg)!.next`text${value}`;",
    ] {
        let text = format!("base{tail}");
        for javascript in [false, true] {
            for decorator in [false, true] {
                for allow_optional_chain in [false, true] {
                    for call in [false, true] {
                        let make_parser = || {
                            let mut parser = Parser::new(
                                if javascript { "a.js" } else { "a.ts" }.into(),
                                &text,
                                LanguageVariant::Standard,
                                javascript,
                            );
                            parser.set_context_flag(decorator, NodeFlags::DECORATOR_CONTEXT);
                            parser.next_token();
                            let expression = parser.parse_primary_expression();
                            (parser, expression)
                        };
                        let (mut actual, expression) = make_parser();
                        let (mut reference, reference_expression) = make_parser();
                        let result = if call {
                            actual.parse_call_expression_rest(0, expression)
                        } else {
                            actual.parse_member_expression_rest(0, expression, allow_optional_chain)
                        };
                        let expected = if call {
                            reference.parse_call_expression_rest_worker(0, reference_expression)
                        } else {
                            reference.parse_member_expression_rest_worker(
                                0,
                                reference_expression,
                                allow_optional_chain,
                            )
                        };
                        assert_eq!(result, expected, "{text}");
                        assert_eq!(actual.scanner.save(), reference.scanner.save(), "{text}");
                        assert_eq!(
                            actual.parse_diagnostics, reference.parse_diagnostics,
                            "{text}"
                        );
                        assert_eq!(actual.context_flags, reference.context_flags);
                        assert_eq!(actual.source_flags, reference.source_flags);
                        assert_eq!(actual.arena.len(), reference.arena.len());
                        assert_eq!(actual.arena.node_arrays(), reference.arena.node_arrays());
                        assert_eq!(
                            actual.arena.array_item_count(),
                            reference.arena.array_item_count()
                        );
                        assert_eq!(
                            actual.arena.identifier_count(),
                            reference.arena.identifier_count()
                        );
                        assert_eq!(
                            actual.arena.factory_node_count(),
                            reference.arena.factory_node_count()
                        );
                        for index in 0..actual.arena.len() as u32 {
                            let id = NodeId::new(index);
                            assert_finished_headers_match(&actual, &reference, id);
                            let mut children = Vec::new();
                            let mut expected_children = Vec::new();
                            for_each_child(&actual.arena, actual.arena.node(id), |child| {
                                children.push(child);
                                false
                            });
                            for_each_child(&reference.arena, reference.arena.node(id), |child| {
                                expected_children.push(child);
                                false
                            });
                            assert_eq!(children, expected_children, "{text}");
                        }
                    }
                }
            }
        }
    }
}

thread_local! {
    static ORIGINAL_EXPRESSION_PATH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn original_expression_path_enabled() -> bool {
    ORIGINAL_EXPRESSION_PATH.with(std::cell::Cell::get)
}

fn with_original_expression_path<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ORIGINAL_EXPRESSION_PATH.with(|flag| flag.set(self.0));
        }
    }
    let _restore = Restore(ORIGINAL_EXPRESSION_PATH.with(|flag| flag.replace(true)));
    f()
}

impl Parser<'_> {
    pub(super) fn original_parse_unary_expression_or_higher(&mut self) -> NodeId {
        if self.is_update_expression() {
            let pos = self.node_pos();
            let update_expression = self.parse_update_expression();
            if self.token() == SyntaxKind::AsteriskAsteriskToken {
                let precedence = get_binary_operator_precedence(self.token());
                return self.parse_binary_expression_rest(precedence, update_expression, pos);
            }
            return update_expression;
        }

        let unary_operator = self.token();
        let start = self.scanner.token_start();
        let simple_unary_expression = self.parse_simple_unary_expression();
        if self.token() == SyntaxKind::AsteriskAsteriskToken {
            let node = self.arena.node(simple_unary_expression);
            let end = node.end as usize;
            if node.kind == SyntaxKind::TypeAssertionExpression {
                self.parse_error_at_position(
                    start,
                    end.saturating_sub(start),
                    &gen::A_type_assertion_expression_is_not_allowed_in_the_left_hand_side_of_an_exponentiation_expression_Consider_enclosing_the_expression_in_parentheses,
                    &[],
                );
            } else {
                self.parse_error_at_position(
                    start,
                    end.saturating_sub(start),
                    &gen::An_unary_expression_with_the_0_operator_is_not_allowed_in_the_left_hand_side_of_an_exponentiation_expression_Consider_enclosing_the_expression_in_parentheses,
                    &[&token_to_string(unary_operator)],
                );
            }
        }
        simple_unary_expression
    }

    pub(super) fn original_parse_update_expression(&mut self) -> NodeId {
        if matches!(
            self.token(),
            SyntaxKind::PlusPlusToken | SyntaxKind::MinusMinusToken
        ) {
            let pos = self.node_pos();
            let operator = self.token();
            self.next_token();
            let operand = self.parse_left_hand_side_expression_or_higher();
            return self.finish_node_data(
                NodeData::PrefixUnaryExpression(PrefixUnaryExpressionData {
                    operator,
                    operand: Some(operand),
                }),
                pos,
            );
        } else if self.language_variant == LanguageVariant::Jsx
            && self.token() == SyntaxKind::LessThanToken
            && self
                .look_ahead(|parser| parser.next_token_is_identifier_or_keyword_or_greater_than())
        {
            return self
                .parse_jsx_element_or_self_closing_element_or_fragment(true, None, None, false);
        }

        let expression = self.parse_left_hand_side_expression_or_higher();
        if matches!(
            self.token(),
            SyntaxKind::PlusPlusToken | SyntaxKind::MinusMinusToken
        ) && !self.scanner.has_preceding_line_break()
        {
            let operator = self.token();
            self.next_token();
            return self.finish_node_data(
                NodeData::PostfixUnaryExpression(PostfixUnaryExpressionData {
                    operator,
                    operand: Some(expression),
                }),
                self.arena.node(expression).pos as usize,
            );
        }
        expression
    }

    pub(super) fn original_parse_left_hand_side_expression_or_higher(&mut self) -> NodeId {
        let pos = self.node_pos();
        let expression = if self.token() == SyntaxKind::ImportKeyword {
            if self.look_ahead(|parser| parser.next_token_is_open_paren_or_less_than()) {
                self.source_flags |= NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT;
                self.parse_token_node()
            } else if self.look_ahead(|parser| parser.next_token_is_dot()) {
                self.next_token();
                self.next_token();
                let name = self.parse_import_meta_property_name();
                let meta = self.finish_node_data(
                    NodeData::MetaProperty(MetaPropertyData {
                        keyword_token: SyntaxKind::ImportKeyword,
                        name: Some(name),
                    }),
                    pos,
                );
                // tsc: `import.defer(...)`/`import.source(...)` (or with
                // `<`) is a phase dynamic import; every other name is
                // import.meta territory.
                if crate::utilities::is_import_phase_meta_property(&self.arena, meta) {
                    if matches!(
                        self.token(),
                        SyntaxKind::OpenParenToken | SyntaxKind::LessThanToken
                    ) {
                        self.source_flags |= NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT;
                    }
                } else {
                    self.source_flags |= NodeFlags::POSSIBLY_CONTAINS_IMPORT_META;
                }
                meta
            } else {
                self.parse_member_expression_or_higher()
            }
        } else if self.token() == SyntaxKind::SuperKeyword {
            self.parse_super_expression()
        } else {
            self.parse_member_expression_or_higher()
        };
        self.parse_call_expression_rest(pos, expression)
    }
}

#[test]
fn ordinary_expression_path_preserves_original_state_and_recovery() {
    let expressions = [
        "value",
        "value + other * next",
        "value ** other ** next",
        "value < other",
        "value >= other",
        "value >> other",
        "value >>>= other",
        "value >",
        "value ?? other || next",
        "value as T satisfies U",
        "value as T + other",
        "value ? left : right",
        "value ? : right",
        "++value",
        "--obj.key",
        "value++",
        "value--",
        "value\n++next",
        "value\u{2028}--next",
        "-value ** other",
        "(<T>value) ** other",
        "<T>value ** other",
        "+(value ** other)",
        "typeof value",
        "delete obj.key",
        "void value",
        "await value",
        "yield * value",
        "new Thing<T>(value).key",
        "new (factory())()",
        "obj?.key!.method<T>(value)",
        "obj?.[key]",
        "obj?.(value)",
        "tag`raw${value}`",
        "super.key(value)",
        "super<T>(value)",
        "super;",
        "import('module')",
        "import.meta.url",
        "import.defer('module')",
        "import.source<T>('module')",
        "import",
        "import.",
        "<Tag value={expr} />",
        "<><Tag /></>",
        "<T,>(value: T) => value",
        "<Tag>",
        "value + ;",
        "value ** -",
        "obj?.",
        "obj[",
        "(value +",
        "@decorator class {}",
        "[left, ...right]",
        "({ key: value, method() { return next; } })",
        "\u{00e9} + other",
    ];
    for text in expressions {
        for javascript in [false, true] {
            for variant in [LanguageVariant::Standard, LanguageVariant::Jsx] {
                for context in [
                    NodeFlags::NONE,
                    NodeFlags::YIELD_CONTEXT,
                    NodeFlags::AWAIT_CONTEXT,
                    NodeFlags::DECORATOR_CONTEXT,
                ] {
                    let make = || {
                        let mut parser =
                            Parser::new("expression.ts".into(), text, variant, javascript);
                        parser.context_flags |= context;
                        parser.next_token();
                        parser
                    };
                    let mut actual = make();
                    let mut reference = make();
                    let result = actual.parse_expression();
                    let expected = with_original_expression_path(|| reference.parse_expression());
                    assert_eq!(
                        result, expected,
                        "{text:?}/{javascript}/{variant:?}/{context:?}"
                    );
                    assert_eq!(actual.scanner.save(), reference.scanner.save(), "{text:?}");
                    assert_eq!(
                        actual.scanner.token_value(),
                        reference.scanner.token_value(),
                        "{text:?}"
                    );
                    assert_eq!(
                        actual.parse_diagnostics, reference.parse_diagnostics,
                        "{text:?}"
                    );
                    assert_eq!(actual.parse_recovery, reference.parse_recovery, "{text:?}");
                    assert_eq!(actual.context_flags, reference.context_flags);
                    assert_eq!(actual.source_flags, reference.source_flags);
                    assert_eq!(
                        actual.statement_has_await_identifier,
                        reference.statement_has_await_identifier
                    );
                    assert_eq!(actual.arena, reference.arena, "{text:?}");
                    for id in actual.arena.node_ids() {
                        assert_finished_headers_match(&actual, &reference, id);
                    }
                }
            }
        }
    }
}

#[test]
fn ordinary_expression_path_preserves_complete_source_files_in_both_jsdoc_modes() {
    let fixtures = [
        "/** @link Thing */ export const v = obj?.key!.method<T>(arg) + next * more ** power;",
        "async function f() { const m = await import('m'); return import.meta.url + import.defer('x'); }",
        "class C extends B { #x = 1; m() { ++this.#x; super.m(); return this.#x++ ** 2; } }",
        "function* f() { yield * [first, second]; const g = async (x: T) => await x; return g; }",
        "const f = <T extends U>(value: T): T => value; const jsx = <Tag value={f(arg)}><Child /></Tag>;",
        "const x = -value ** power; const y = <Type>value ** power; const z = value as T + other;",
        "/** @typedef {{ value: number }} Thing */ const v = obj?.method?.(arg); v\n++next;",
        "@dec class C { @other m() { return (factory())?.key satisfies T; } }",
        "export const x = import.; class C extends B { m() { super; } } const y = value ? :;",
        "const x = <Tag>; const y = obj?.; const z = new Thing<; function f( { return - **; }",
    ];
    for text in fixtures {
        for script_kind in [
            ScriptKind::Ts,
            ScriptKind::Js,
            ScriptKind::Tsx,
            ScriptKind::Jsx,
        ] {
            for js_doc_parsing_mode in [
                JSDocParsingMode::ParseAll,
                JSDocParsingMode::ParseForTypeErrors,
            ] {
                let snapshot =
                    TextSnapshot::new(text.to_owned(), tsc_diagnostics::DocumentVersion::default());
                let options = ParseOptions {
                    script_kind,
                    js_doc_parsing_mode,
                    node_id_base: 37,
                    node_array_id_base: 19,
                    ..ParseOptions::default()
                };
                let actual = crate::parse_source_file_from_snapshot(
                    "path.tsx",
                    std::sync::Arc::clone(&snapshot),
                    options.clone(),
                    None,
                );
                let reference = with_original_expression_path(|| {
                    crate::parse_source_file_from_snapshot("path.tsx", snapshot, options, None)
                });
                assert_eq!(
                    actual, reference,
                    "{text:?}/{script_kind:?}/{js_doc_parsing_mode:?}"
                );
            }
        }
    }
}

/// `comment_ranges` against a reading of the same rule character by
/// character: the ranges of the comments before a position (and of those
/// after it on its line), at every position of texts that carry each
/// character the rule decides by.
#[test]
fn comment_ranges_agree_with_the_reading_by_characters() {
    fn by_characters(text: &str, pos: usize, trailing: bool) -> Vec<(usize, usize)> {
        let mut cursor = pos.min(text.len());
        let mut collecting = trailing;
        let mut ranges = Vec::new();
        let mut pending = None;
        if cursor == 0 {
            collecting = true;
            cursor = crate::scanner::get_shebang(text).len();
        }
        'scan: while cursor < text.len() {
            let ch = text[cursor..].chars().next().unwrap();
            match ch {
                '\r' | '\n' => {
                    if ch == '\r' && text[cursor + 1..].starts_with('\n') {
                        cursor += 1;
                    }
                    cursor += 1;
                    if trailing {
                        break;
                    }
                    collecting = true;
                }
                ' ' | '\t' | '\u{000B}' | '\u{000C}' => cursor += ch.len_utf8(),
                '/' if text[cursor..].starts_with("//") => {
                    let start = cursor;
                    cursor += 2;
                    while cursor < text.len() {
                        let ch = text[cursor..].chars().next().unwrap();
                        if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                            break;
                        }
                        cursor += ch.len_utf8();
                    }
                    if collecting {
                        if let Some(previous) = pending.replace((start, cursor)) {
                            ranges.push(previous);
                        }
                    }
                }
                '/' if text[cursor..].starts_with("/*") => {
                    let start = cursor;
                    cursor += 2;
                    if let Some(close) = text[cursor..].find("*/") {
                        cursor += close + 2;
                    } else {
                        cursor = text.len();
                    }
                    if collecting {
                        if let Some(previous) = pending.replace((start, cursor)) {
                            ranges.push(previous);
                        }
                    }
                }
                _ if ch > '\u{7f}' && crate::scanner::is_whitespace_like(ch) => {
                    cursor += ch.len_utf8()
                }
                _ => break 'scan,
            }
        }
        ranges.extend(pending);
        ranges
    }
    let texts = [
        "#!/usr/bin/env node\n// a\n/* b */ x",
        "// one\r\n// two\r// three\n/** doc */\nfunction f() {}",
        "// ends at a line separator\u{2028}// next\u{2029}/* c */ y",
        "// an ellipsis \u{2026} and a dagger \u{2020} stay inside\n/* d */",
        "// \u{e2}\u{2027}\u{202a} beside the separators\u{2028}x",
        "/* unterminated",
        "/**/ /***/ /** */ /* * / */ z",
        " \t\u{000B}\u{000C}\u{00A0}\u{3000}\u{FEFF}// after white space outside ASCII\nq",
        "\u{0085}// after NEXT LINE\n",
        "\u{200B}// after a zero width space\n",
        "/ not a comment",
        "x // trailing\n// leading of the next\n y",
        "/* a */ /* b */\n/* c */ w",
        "\u{e9}// after a letter outside ASCII\n",
        "// the last line has no line break",
        "/* \u{65e5}\u{672c}\u{8a9e} */ // \u{1f600}\r\n\r\n/** z */",
        "",
    ];
    let mut compared = 0;
    for text in texts {
        for pos in (0..=text.len()).filter(|&pos| text.is_char_boundary(pos)) {
            for trailing in [false, true] {
                assert_eq!(
                    comment_ranges(text, pos, trailing),
                    by_characters(text, pos, trailing),
                    "{text:?} at {pos}, trailing {trailing}"
                );
                compared += 1;
            }
        }
    }
    assert!(compared > 800);
}

/// The text of a JSDoc comment keeps the indentation past its margin as it
/// is written (white space outside ASCII counts by UTF-16 code units, as
/// JavaScript's `slice` counts), in the comment's body and in a tag's
/// comment; and the comments of one file do not share pieces.
#[test]
fn jsdoc_indentation_past_the_margin_is_kept_as_written() {
    fn body(parser: &mut Parser<'_>, start: usize, end: usize) -> Option<String> {
        let doc = jsdoc::parse_jsdoc_comment(parser, start, end, NodeFlags::NONE);
        let data = parser.arena.node(doc.node).as_js_doc().unwrap();
        data.comment.map(|comment| {
            let crate::JSDocComment::Text { text, .. } = comment else {
                panic!("expected a plain comment")
            };
            parser.arena.text_utf8(text).to_owned()
        })
    }
    fn first_tag_comment(parser: &mut Parser<'_>, start: usize, end: usize) -> Option<String> {
        let doc = jsdoc::parse_jsdoc_comment(parser, start, end, NodeFlags::NONE);
        let data = parser.arena.node(doc.node).as_js_doc().unwrap();
        let tags = parser.arena.node_array(data.tags.unwrap());
        let tag = parser.arena.node(tags.nodes[0]);
        let comment = match tag.data() {
            NodeData::JSDocParameterTag(data) => data.comment,
            NodeData::JSDocReturnTag(data) => data.comment,
            NodeData::JSDocTag(data) => data.comment,
            other => panic!("unexpected tag {other:?}"),
        };
        comment.map(|comment| {
            let crate::JSDocComment::Text { text, .. } = comment else {
                panic!("expected a plain comment")
            };
            parser.arena.text_utf8(text).to_owned()
        })
    }
    for (source, expected) in [
        (
            "/**\n * first\n *   indented\n * last\n */",
            "first\n  indented\nlast",
        ),
        (
            "/**\n * first\n * \u{3000}\u{3000}wide\n */",
            "first\n\u{3000}\u{3000}wide",
        ),
        ("/**\n *  first\n * \u{3000}x\n */", "first\nx"),
        (
            "/**\n * ```ts\n *   const a = 1;\n *     nested();\n * ```\n */",
            "```ts\n  const a = 1;\n    nested();\n```",
        ),
    ] {
        let mut parser = Parser::new("body".into(), source, LanguageVariant::Standard, false);
        assert_eq!(
            body(&mut parser, 0, source.len()).as_deref(),
            Some(expected),
            "{source:?}"
        );
    }
    for (source, expected) in [
        // A tag's text that begins on the tag's line sets the margin there.
        (
            "/**\n * @param x first\n *     second\n *   third\n */",
            "first\nsecond\nthird",
        ),
        (
            "/**\n * @returns the\n * \u{3000}\u{3000}wide\n *  \u{a0}narrow\n */",
            "the\nwide\nnarrow",
        ),
        // A text that begins on the next line keeps its indentation.
        (
            "/**\n * @returns\n *   the value\n *     indented\n */",
            "  the value\n    indented",
        ),
        (
            "/**\n * @param x\n *     first\n *       second\n */",
            "    first\n      second",
        ),
        (
            "/**\n * @example\n *   const a = 1;\n *     nested();\n */",
            "  const a = 1;\n    nested();",
        ),
        (
            "/**\n * @example\n * \u{3000}\u{3000}wide\n *  \u{a0}narrow\n */",
            "\u{3000}\u{3000}wide\n \u{a0}narrow",
        ),
    ] {
        let mut parser = Parser::new("tag".into(), source, LanguageVariant::Standard, false);
        assert_eq!(
            first_tag_comment(&mut parser, 0, source.len()).as_deref(),
            Some(expected),
            "{source:?}"
        );
    }
    // Two comments of one file, parsed one after the other by one parser.
    let source = "/**\n * one\n *   more\n */\n/**\n * two\n */";
    let second = source.rfind("/**").unwrap();
    let mut parser = Parser::new("two".into(), source, LanguageVariant::Standard, false);
    assert_eq!(
        body(&mut parser, 0, second - 1).as_deref(),
        Some("one\n  more")
    );
    assert_eq!(
        body(&mut parser, second, source.len()).as_deref(),
        Some("two")
    );
}

/// The JSDoc parser measures every piece of a comment in UTF-16 code units
/// and reads that length from the bytes: one unit for each byte that begins
/// a character, one more for a character of four bytes.
#[test]
fn the_utf16_length_of_a_text_is_read_from_its_bytes() {
    for text in [
        "",
        "a",
        " * @param x the value",
        "\u{e9}",
        "\u{65e5}\u{672c}\u{8a9e}",
        "a\u{a0}b\u{3000}c\u{feff}",
        "\u{2028}\u{2029}",
        "\u{1f600}",
        "a\u{1f600}b\u{1d4b3}c",
        "\u{7f}\u{80}\u{7ff}\u{800}\u{ffff}\u{10000}\u{10ffff}",
    ] {
        assert_eq!(
            jsdoc::utf16_len(text),
            text.encode_utf16().count(),
            "{text:?}"
        );
    }
}
