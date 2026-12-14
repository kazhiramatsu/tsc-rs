# tsgo の bug と思われる現象のメモ

利用者の指示（2026-10-17）：「tsgo のバグと思われる現象はメモしておいてくださいね」。
tsgo（TypeScript 7.1、vendored commit aa814927）と比べていて、tsgo の側が怪しいと
判断した現象をここに積む。本家（microsoft/TypeScript）への報告は利用者が行う
（AI 利用の開示が必要。本家の test 追加 PR の材料は `target/claude-tools/handover/upstream-tests-pr.md`、
`target/` 以下で未 commit）。tsc-rs 側の扱いは原則「tsgo に合わせる」。例外は
利用者の決定があるものだけ（下表の「tsc-rs の扱い」）。

書式：見つけた日 / 見つけた場所 / 現象 / 根拠（再現と tsgo の該当 code）/ tsc-rs の扱い /
本家への報告の状態。新しく見つけたら末尾に足し、報告したら状態を更新する。

## 一覧

### 1. auto-import が、export を augment するだけの file を specifier に選ぶ（run ごとに違う）

- 見つけた日・場所：2026-10-16、hono・vue・effect・playwright の LSP session（PR #827）。
- 現象：auto-import の module specifier が session ごとに変わり、ときに symbol を export して
  いない file（augment するだけの file：hono の `../..`、effect の `./http-api/HttpApiSchema.ts`、
  `@types/codemirror` の addon）を指す。その import は書いても解決しない。
- 根拠：`tsc/internal/ls/autoimport` の group は Go の map 順で処理され、specifier の cache は
  importing file ごとに export の file で引かれる。先に処理された group の答えが後の group にも
  使われるため、augment 側が先に来ると無効な specifier になる。再現
  `lsp-compare/repro/{vue-mini,hono-mini,cm-mini}`、tsgo を 3〜11 回走らせた記録
  （`out-hono-*`、`out-vue-tsgo*`）。本家に該当 issue は無い（2026-10-16 時点。#64821 は別件）。
- tsc-rs の扱い：利用者の決定（2026-10-16）で、tsgo の答えに無効な import が混じるときは宣言
  file（有効な方）を返す。tsgo が有効な答えの間で揺れるときは最頻の答え（PR #827 の
  `fill_shared_specifiers`）。
- 報告：下書き `target/claude-tools/handover/tsgo-autoimport-issue.md`、未投稿（利用者の判断待ち）。

### 2. 未 build の参照先出力に redirect される root に、file も診断も出ない

- 見つけた日・場所：2026-10-17、astro の `markdoc` の tsconfig（PR #828、`compare-all.sh`）。
- 現象：参照 project が持つ file を `include` が含むと、その root は参照先の出力 `.d.ts` に
  redirect される。出力が未 build だと tsgo は file を program に入れず、診断も出さない。
  TypeScript 6.0.3 は TS6305（「出力 '…' は source '…' から build されていない」）を報告する。
- 根拠：再現 `~/dev/real-projects.noindex/lsp-compare/repro/astro-refs`（`pkg/tsconfig.json`、`${configDir}` を
  使う `extends`、`references: [./tsconfig.test.json]`、test 側の `include` が `components/**/*` も含む）を `-p` で
  build すると、tsc 6.0.3 は exit 2 で `error TS6305: Output file '.../out/components/a.d.ts' has not been built
  from source file '.../components/a.ts'.`（`The file is in the program because: Matched by include pattern
  './components/'`）、tsgo aa814927 は exit 0・診断無し・`a.ts` は `--listFiles` に出ず、出力は `tsbuildinfo` だけ。
  astro 本体では `packages/markdoc` などがこの形。
- tsc-rs の扱い：tsgo に合わせる（`loader.rs resolve_root_sources` が redirect 先の無い root を落とす）。
- 報告：本家の test 追加 PR の材料（`upstream-tests-pr.md`）に「test で固定するより issue 向き」と
  して判断材料を置いた。未投稿。

### 3. `@this` の parameter の definition が空の範囲

- 見つけた日・場所：2026-10-17、svelte の LSP session（PR #829）。
- 現象：JavaScript の関数の JSDoc `@this {T}` から作られる hosted parameter の名前が位置 0 の
  node で、`textDocument/definition` の `targetRange`/`targetSelectionRange` が `0:0` になる。
- 根拠：tsgo の reparser が `@this` の parameter 名を Loc 0 で作る。再現は svelte の
  `packages/svelte/src` の該当 file（session の `differing.jsonl`、`out-svelte`）。
- tsc-rs の扱い：正しい範囲を返す（1. と同じく、tsgo の答えが使えないときは有効な答え）。
- 報告：未投稿。

### 4. hover の表示が checker の状態で変わる（session の前の file 次第）

- 見つけた日・場所：2026-10-16〜17、hono `Context<any, any, {}>.header`（tsgo 11 回中 6 回は
  具体化した形、5 回は宣言の型引数の形）、svelte `Value<V = unknown>.equals`（`Value<V>`）。
- 現象：同じ file の同じ位置の hover が run ごとに違う。前に開いた file の check が、対象の
  型の member を型解決前に instantiate していたかどうかで表示が変わる。
- 根拠：単独で record すると両 server とも同じ答え。`lsp-compare/replay.py` で session の
  file 列を二分探索できる。
- tsc-rs の扱い：単独 session の答え（checker の状態に依らない形）を返す。bounded（class B/C）。
- 報告：未投稿（非決定性の報告は 1. と合わせるのがよい）。

### 5. JSDoc の `@returns {x is T}` の `x` に symbol が無い（`asserts x is T` には有る）

- 見つけた日・場所：2026-10-17、svelte の documentHighlight（PR #829）。
- 現象：JavaScript の `@returns {x is T}` の `x` は highlight・references に含まれず、
  `@returns {asserts x is T}` の `x` は含まれる。
- 根拠：tsgo は JSDoc の名前を reparse した clone 経由で解決するが、clone を位置の二分探索で探す
  `ast.GetReparsedNodeForNode` は clone の根と同じ位置から始まる node（型の先頭 token）を
  取りこぼす。checker の表示（述語の型）は clone 経由で正しく解決する。
- tsc-rs の扱い：tsgo に合わせた（`location.rs`、test
  `a_plain_jsdoc_predicate_does_not_name_its_parameter`）。本家で直れば追随する。
- 報告：未投稿。

### 6. LSP test suite の 1 case が run ごとに違う

- 見つけた日・場所：2026-10-15、tsgo の language server test 4,584 件の再生（packet ts71-lsp）。
- 現象：4,584 件中 1 件は tsgo 自身の答えが run ごとに変わる（README の「4,583 of 4,584」）。
- tsc-rs の扱い：記録のみ。
- 報告：未投稿。

### 7. JSDoc の型位置に書いた値（型を持たない symbol）が TS2749 になる

- 見つけた日・場所：2026-10-17、webpack の `lib/javascript/JavascriptParser.js`（`@property {InstanceType<ESMStarExportsList>=}`、
  `ESMStarExportsList` は値だけを export する `@import` の binding）。
- 現象：tsgo は「'X' refers to a value, but is being used as a type here. Did you mean 'typeof X'?」（TS2749）を報告する。
  TypeScript 6.0.3 は JS file の JSDoc では値を型として読む（`getTypeFromJSDocValueReference`）ので報告しない。
- 根拠：tsgo `checker.go` `getTypeReferenceType` の末尾が `// !!! Resolving values as types for JS` のまま `errorType` を返し、
  `getSymbolFromTypeReference` は Type の意味だけで解決する（6.0.3 の Type|Value の再試行が無い）。再現
  `lsp-compare/repro/webpack-mini`（`lib/main.js` の `List`）：tsc 6.0.3 exit 0、tsgo は TS2749。
- tsc-rs の扱い：tsgo に合わせてある（`annotate.rs` も Type の意味だけ）。本家が実装すれば追随する。
- 報告：未投稿（tsgo の TODO らしく、issue というより実装待ち）。

### 8. JS の setter の `@returns` が TS1095、`for (const /** @type {T} */ x of …)` が TS2483

- 見つけた日・場所：2026-10-17、webpack の `lib/graph/AsyncDependenciesBlock.js`（setter）、`lib/hmr/HotModuleReplacementPlugin.js`（for-of）。
- 現象：tsgo は JS file で `set x(v) {}` に `@returns {void}` があると「A 'set' accessor cannot have a return type annotation.」（TS1095）、
  for-of の変数に `@type` があると「The left-hand side of a 'for...of' statement cannot use a type annotation.」（TS2483）を報告する。
  tsc 6.0.3 はどちらも報告しない（JSDoc の型は注釈ではない）。
- 根拠：tsgo の reparser が `@returns` を setter の戻り値注釈に、`@type` を for-of 変数の型注釈にしてから文法検査が走る。再現
  `lsp-compare/repro/fn-type-tag/a.js`。
- tsc-rs の扱い：tsgo に合わせた（PR #832、`functions.rs check_grammar_accessor`・`statements.rs`、test
  `reparsed_setter_returns_and_for_of_variable_types_are_grammar_errors`）。
- 報告：未投稿。

### 9. `@this` が `@type` より前にある関数宣言では `@type` の signature が効かない

- 見つけた日・場所：2026-10-17、webpack の `lib/module/Generator.js`（`/** @this {ByTypeGenerator} @type {GenerateErrorFn} */ function generateError(error, module, generateContext)`）。
- 現象：tsgo では parameter が全部 `any`（TS7006）。`@type` を先に書けば効く。tsc 6.0.3 はどちらの順でも `@type` の signature を使う。
- 根拠：reparser は tag を順に処理し、`@this` が型付きの `this` parameter を先に足すので、`@type` の「parameter に型が無いとき」条件
  （reparser.go の `noTypedParams`）が偽になる。再現 `lsp-compare/repro/alias-empty/a.js` の `g`。
- tsc-rs の扱い：tsgo に合わせた（PR #832、`hosted.rs reparse_type_tag` の `typed_this`、test
  `a_this_tag_before_a_function_s_type_tag_leaves_its_parameters_untyped`）。
- 報告：未投稿。

### 10. 入れ子の `@type` cast の内側の型参照が references・highlight に出ない

- 見つけた日・場所：2026-10-17、webpack の `lib/javascript/syntax-printer.js`（`/** @type {Node[]} */ (\n /** @type {Node[] | null} */ (null))` が多数）。
- 現象：内側の cast の JSDoc の中にあるものが tsgo の位置探索に届かない：型名の hover・definition・references が無く、型位置の `null` が
  keyword references・documentHighlight に出ず（webpack で references 12 件 +45 ずつ、highlight 3 件）、cast の括弧の中に書いた arrow の
  `@param` 名も highlight に出ない（`lib/index.js:140`）。1 行の入れ子でも同じ（以前の「1 行なら数えられる」は誤り：hover 11:51 は null）。
  TypeScript 6.0.3 は全部届く。
- 根拠：tsgo の reparser は `/** @type {T} */ (e)` の括弧の中身を `e as T` に置き換える（reparser.go 382-389、`parent.SetExpression(makeNewCast(…))`）。
  `as` node は自分の JSDoc を持たず Pos は `e` の full start なので、`astnav.getTokenAtPosition` の `GetTokenPosOfNode(as, includeJSDoc=true)` は
  `e` の先頭 JSDoc を飛ばした `(` になり、`e` 自身の JSDoc の中の位置は「どの子にも含まれない」。外側の cast の JSDoc は括弧 node 自身のものなので
  届く。再現 `lsp-compare/repro/nested-cast`（documentHighlight 9:32：tsgo 3 件・tsc-rs 5 件、hover 11:51：tsgo null）、`repro/w2-arrow`。
- tsc-rs の扱い：利用者の決定（2026-10-17「入れ子castはtsgoに合わせてください」）で tsgo に合わせた（PR #833、`ls/astnav.rs start_of_node` が
  hosted cast の operand の自分の JSDoc を start に含めない、test `a_nested_cast_s_jsdoc_is_out_of_reach_for_highlights`・
  `a_nested_cast_s_type_name_has_no_hover`）。
- 報告：未投稿。

### 11. reparse した宣言への definition の targetRange が `0:0`

- 見つけた日・場所：2026-10-17、webpack の `lib/javascript/syntax-parser.js:7493`、`lib/resolve/getResolveOptionsKey.js:30`、`lib/template/ChunkTemplate.js:173`。
- 現象：definition が同じ file の `0:0` を指す。3 件とも `@this {T}` を持つ関数の中の `this`（`syntax-parser.js:7493` の `this.value`、
  `getResolveOptionsKey.js:30` の `this[name]`、`ChunkTemplate.js:173` の `this._outputOptions`）で、3. と同じ（reparse した `this` parameter の
  名前が Loc 0）。preact の `component.js` でも 3 件同じ。
- tsc-rs の扱い：3. と同じ（`@this` tag の `this` の範囲を返す）。
- 報告：未投稿。

### 12. JSDoc cast の括弧の中身は flow 解析の reference にならない

- 見つけた日・場所：2026-10-17、webpack の `lib/javascript/ScopeAnalyzer.js:144`
  （constructor の `this.variableScope = isVarScope ? this : /** @type {Scope} */ (upper).variableScope;`）。
- 現象：tsgo は `(upper).variableScope` を flow 解析の reference にしない（TS2565「used before being assigned」が出ない）。
  TypeScript 6.0.3（webpack の node_modules の tsc）は cast の有無によらず TS2565 を報告しない。tsgo は cast 無しの `upper.depth` だけ報告し、
  tsc-rs もそこは修正前から tsgo と同じ。
- 根拠：tsgo の reparser は cast を `as` 式にし、binder の `isNarrowableReference` に `as` の arm が無い（parenthesized・non-null はある）ので
  flow node が付かず、`getFlowTypeOfReference` は宣言型を返す。再現 `lsp-compare/repro/w2-scope/scope.js`。
- tsc-rs の扱い：tsgo に合わせた（PR #832、binder `node_util::is_narrowable_reference`、test
  `a_property_read_through_a_jsdoc_cast_is_not_a_flow_reference`）。checker 側の `getReferenceCandidate`・`isMatchingReference` は既に cast を通さない。
- 報告：未投稿（6.0.3 との差として報告候補）。

### 13. `@import` の default 名が、file によっては class の references に出ない

- 見つけた日・場所：2026-10-17、webpack の `lib/module/NormalModule.js:170`（`/** @import Generator, { GenerateErrorFn } from "./Generator" */`）、
  同じ形が Compilation.js（ModuleFactory）、NormalModule.js（Parser）、JavascriptGenerator.js（DependencyTemplate）、ConcatenatedModule.js（Hash）。
- 現象：`class Generator`（Generator.js:70）の references に tsgo は `@import` の default 名（170:12）を含めない（named binding や `@type {Generator}` の
  使用は含める）。小さい再現（`repro/w2-import`、`w2-import2`：同じ CommonJS `module.exports = X` + `@import X, { T } from`）では tsgo も含めるので、
  file の中身（多数の多行 `@import`・typedef）に依存する。
- 根拠の候補：memo 5 と同じ `ast.GetReparsedNodeForNode` の位置二分探索（JSDoc の識別子を reparse した clone に写す）が、近くの clone の並びで
  取りこぼし、`getSymbolAtLocation` が nil になる。未確認。
- tsc-rs の扱い：bounded で残す（利用者の決定 2026-10-17「@importの件はboundedで残してOKです」）。合わせるには tsgo の clone 列（file 内の
  reparse 位置の列）を模す必要があり重い。webpack の 5 件（references +1 ずつ）はこの扱い。
- 報告：未投稿。

### 14. constructor の `this[SYMBOL] = …` に TS2323「Cannot redeclare exported variable '\xFEassignment'」

- 見つけた日・場所：2026-10-17、ESLint 8ffeb8c の `lib/languages/js/source-code/token-store/index.js:298-300`
  （`this[TOKENS] = tokens;`、`this[COMMENTS] = comments;`、`this[INDEX_MAP] = …`：computed な symbol key への代入 3 つ）。
- 現象：tsgo が TS2323「Cannot redeclare exported variable '�assignment'」を 3 回報告する。名前は内部名
  `ast.InternalSymbolNameAssignmentDeclaration`（`"\xFE" + "assignment"`、symbol.go）がそのまま漏れたもので、error 自体も根拠が無い（export も
  再宣言も無い）。TypeScript 6.0.3 は何も報告しない。tsc-rs も報告しない。
- 根拠：未確認（binder が computed key の `this` 代入を internal 名で宣言し、checker の重複宣言検査がそれを export 名と見なす経路が疑わしい）。
- tsc-rs の扱い：提案 = bounded（壊れた内部名の error は再現しない。利用者の判断待ち）。ESLint の session の 1 件（diagnostic）はこの扱い。
- 報告：未投稿（報告候補）。

### 15. 型の無い `@property` に Member の implicit any（TS7008 / suggestion TS7045）

- 見つけた日・場所：2026-10-18、prettier 344d6dc の `src/cli/context.js:9-17`（`@typedef {Object} Context` の `@property logger` 等、型無し 6 つ）。
- 現象：tsgo は reparse した property signature の型を `checkPropertySignature` で解決するので、型の無い `@property`・`@param options.x` に
  「Member 'logger' implicitly has an 'any' type」（noImplicitAny なら TS7008 の error、そうでなければ TS7045 の suggestion）を、その property を
  誰も使わなくても報告する。TypeScript 6.0.3 は、その property の型を何かが要求した時だけ「Variable 'logger' implicitly has an 'any' type」
  （TS7005/7043）を報告する。バグではなく 6.0.3 との差（reparse 設計の帰結）。
- 再現：`target/claude-tools/handover/repro/tprop/a.js`（strict：tsgo TS7008 ×3、6.0.3 系の tsc-rs は TS7005 ×3）。
- tsc-rs の扱い：tsgo に合わせた（PR #834：`check.rs check_jsdoc_property_like_tag` が type literal の tag の型を解決し、`widen.rs report_implicit_any`
  が Member の文言を使う。test `untyped_property_tags_of_a_type_literal_are_implicit_any_members`）。
- 報告：不要（差の記録のみ）。

### 16. `declare module "*.scss"` の `declare` への typeDefinition が、pattern module を使う import を見た後は `[]` になる

- 見つけた日・場所：2026-10-18、Excalidraw 4c37956 の `packages/excalidraw/global.d.ts:58`（`declare module "*.scss";`）への
  typeDefinition（58:0 = `declare` keyword）。
- 現象：その file だけを開いた server は宣言自身の位置（targetSelectionRange = `"*.scss"`）を返すが、`.scss` を import する file
  （`components/Card.tsx`）を先に開いて診断してから聞くと `[]` を返す。tsgo・tsc-rs とも同じ（1 file の probe は両者とも位置、
  `--touch components/Card.tsx` の後は両者とも `[]`）。session では tsgo が位置、tsc-rs が `[]` と分かれた＝答えが server 内の状態
  （pattern ambient module を解決済みかどうか）に依存している。
- 根拠：未確認（pattern module を解決すると module symbol の links が変わり、`declare` keyword からの型定義探索が空になる経路が疑わしい）。
- tsc-rs の扱い：bounded（同じ条件では同じ答え；session の差は状態の順序）。Excalidraw の session の 1 件（typeDefinition）はこの扱い。
- 報告：未投稿（報告候補：どちらの答えが意図かは本家の判断）。

### 17. 直前の comment に `import` という語がある dynamic import は、include の理由が 2 回出る

- 見つけた日・場所：2026-11-12、VS Code の `src/vs/platform/agentHost/node/agentHostServerMain.ts`（`// Dynamic import to avoid loading test code.`
  の次の行の `import('../test/node/mockAgent.js')`）。`--explainFiles` で `vs/platform/agentHost/test/node/mockAgent.ts` の
  「Imported via '../test/node/mockAgent.js' from file '…/agentHostServerMain.ts'」が tsgo では 2 行、tsc-rs では 1 行。
- 現象：dynamic import（JS では `require` も）の呼び出しの leading trivia に `import` / `require` という文字列があると、その呼び出しが
  import の一覧に重複して入る。file の一覧・診断は変わらず、include の理由（と import の数）だけが増える。
- 根拠：tsgo `ast/utilities.go:2844-2872` `ForEachDynamicImportOrRequireCall` は source の文字列から `import` / `require` を探し、
  見つかった位置の node を `GetNodeAtPosition` で引く。comment の中の一致は、その comment を leading trivia に持つ呼び出しに解決されるので、
  本物の `import(` の一致と合わせて同じ呼び出しが 2 回 callback に渡る。
- 再現：`main.ts` に `// Dynamic import to avoid loading test code.` と `import('./dep.js').then(() => {});` の 2 行、`dep.ts` を置き、
  `--explainFiles`：tsgo は `dep.ts` の理由を 2 行、tsc-rs（main 70b7bb9a9）は 1 行（fixture は lane fe-fused の
  `fixtures/duplicate-dynamic-import`）。
- tsc-rs の扱い：tsgo に合わせる（行 F4：import の出現の一覧を tsgo の走査の順序と重複どおりにする。checker の割り当てに使う import の数は
  既に同じ規則 — `crates/program/src/module_requests.rs` の `dynamic_import_count`）。#985 で着地（main 97c9dd621）。
- 報告：未投稿（報告候補：comment の中の語で import が重複するのは意図した挙動ではなさそう）。

### 18. `--watch` の source cache は file 名の表記を見ない（`--explainFiles` の file 名が one-shot と変わる）

- 見つけた日・場所：2026-11-12、lane loader-diffs-3 の最小入力 `watch-canonical-source-name`（`files` が `globals.d.ts`・`main.ts`・`dep.ts`、
  `main.ts` は `import './Dep.js';`、大文字小文字を区別しない file system）。
- 現象：`tsc -p . --explainFiles` は TS1261 に続けて file を `Dep.ts`（import の表記）で並べるが、同じ入力の
  `tsc -p . --explainFiles --watch` は `dep.ts` で並べる（TS1261 の本文はどちらも `Dep.ts` と `dep.ts` を名指す）。理由の行は同じ。
- 根拠：tsgo `execute/watcher.go:35-52` `watchCompilerHost.GetSourceFile` は parse 済みの source を `opts.PathKey`（正規化した path）と
  mtime だけで cache し、hit すると要求された `opts.FileName` の表記も他の parse option も見ずに cache の `SourceFile` を返す。config の
  root として先に `dep.ts` が parse されるので、後の import の `Dep.ts` の要求が同じ `SourceFile`（file 名 `dep.ts`）を受け取る。
- 再現：上の 5 file（`handover/arch-arena/lanes/loader-diffs-3/final-1112/fixtures/watch-canonical-source-name/`；完全な出力は同じ packet の
  `DIFFS-found.md` の F7）。one-shot の tsgo（aa8149273）は `Dep.ts`、watch は `dep.ts`、tsc-rs は両方 `Dep.ts`。
- tsc-rs の扱い：bounded（one-shot の tsgo と同じ表記を watch でも出す）。合わせるには watch の host に「正規化した path で引く parse cache」の
  protocol が要り、loader の読み込み口をまたぐ — front end の作り直し（lane fe-fused / direct-land）の後に判断する。
- 報告：未投稿（報告候補：cache の key に表記と parse option が入っていない — 表記だけでなく、option の違う要求にも古い tree を返しうる）。

### 19. file の redirect / module 形式の説明は「最初に求めた側の表記」で cache され、以後の `--explainFiles` にも出る

- 見つけた日・場所：2026-11-12、lane fe-fused / loader-diffs-3 の最小入力 `casing-package-explain`（`"type": "module"` の package で、
  `main.ts` が `./Dep.js` を import し、`files` に `dep.ts` がある）。
- 現象：`tsc -p . --explainFiles` で、TS1261 の末尾に `File is ECMAScript module because '<絶対 path>/package.json' has field "type" …`
  が付き、その後の `--explainFiles` の `Dep.ts` の項目も **絶対 path** の同じ行になる（他の file は相対 path）。構文 error がある
  program では診断が materialize されないので、同じ file が相対 path で出る。
- 根拠：tsgo `compiler/includeprocessor.go:125-184` は file の説明（project 出力・package redirect・module 形式）を **file path だけを key に**
  cache し、表記を決める renderer が key に入っていない。処理診断（TS1261・TS1149・TS6059・TS6307）は絶対 path で求め
  （`processingDiagnostic.go:100-108`）、`--explainFiles` は相対 path で求める（`program.go:2144-2158`）ので、先に求めた側の表記が残る。
  構文 error のときは `GetDiagnosticsOfAnyProgram` が program の getter を飛ばす（`program.go:2033-2070`）。
- 再現：上の入力（`handover/arch-arena/lanes/loader-diffs-3/final-1112/fixtures/casing-package-explain/`；規則 10 項と完全な出力は同じ
  packet の `F5-RULE.md`）。
- tsc-rs の扱い：tsgo に合わせる（#985：説明は処理診断が最初に materialize されるとき — command・API・language service の semantic
  getter、build info の error 状態の収集 — に付け、loader は cache を先に埋めない；fixture 23 + 18 + 2 + 30 件で固定）。
- 報告：未投稿（報告候補：cache の key に表記が入っていないため、同じ一覧の中で絶対 path と相対 path が混ざる）。

### 20. 再帰的な型で instantiation の上限に達し、その診断が `--checkers` で変わる（zod）

- 見つけた日・場所：2026-11-16/17、zod（bench corpus `2bf7b06`、`tsconfig.bench-noemit.json`）。`packages/zod/src/v4/classic/schemas.ts:2906`
  と `packages/zod/src/v4/mini/schemas.ts:1968` — 再帰的な JSON schema の型
  （`type _ZodJSONSchema = ZodUnion<[…, ZodArray<ZodJSONSchema>, ZodRecord<ZodString, ZodJSONSchema>]>` と、それを継いで
  `input` / `output` を上書きする interface）。
- 現象：tsgo は TS5115「Instantiations of the following types appear infinitely circular: 'IsOptionalIn', '$ZodTypeInternals',
  '$InferZodRecordInput'」を出す。`--checkers 1` では上の 2 箇所に各 1 件、加えて `mini/tests/assignability.test.ts:149` と
  `mini/tests/object.test.ts:275` に TS2344。`--checkers 4`（既定）では TS5115 が 4 件（上の 2 箇所 +
  `classic/tests/codec-examples.test.ts:548` + `classic/tests/index.test.ts:814`）で、TS2344 は 0 件。zod が開発に使う
  TypeScript 5.5.4（zod の `node_modules`）と TypeScript 6.0.3 は、同じ設定で上限の診断も TS2344 も出さない。
- 根拠：上限（`instantiateTypeWithAlias`、深さ 100 または 1 文 500 万回）に達すると、そのとき検査中の文に診断が付き、途中の結果は
  error 型のまま cache される。どの文が最初に達するか、どの中間結果が error になるかは、その checker がそれまでに何を検査したかで
  決まる。1 つの checker の中でも file の順序で変わる（tsc-rs の検証用実行で、test file を `schemas.ts` より先に検査すると TS5115 が
  その test file の文へ移り、TS2344 が消える。`--checkers 1` にだけ出る TS2344 の 2 件は、冷えた状態で検査すると出ない）。
  pin より新しい tsgo（v7.1-beta）は、`--checkers 1` の出力は pin と同じで、`--checkers 4` では TS5115 の場所が変わる
  （`classic/tests/index.test.ts:814` の代わりに `mini/tests/index.test.ts:950`、TS2344 が `mini/tests/object.test.ts:275` に 1 件）—
  4 checker の出力は「どの checker がその型の族に最初に当たるか」の偶然で決まっている。
- 再現：`cd <zod> && tsgo -p tsconfig.bench-noemit.json --pretty false --checkers 1`（43 行）と `--checkers 4`（39 行）、
  `node node_modules/typescript/bin/tsc -p tsconfig.bench-noemit.json --pretty false`（46 行、TS2589 / TS5115 / TS2344 なし）。
- tsc-rs の扱い：tsgo に合わせている（checker 数 1 と 4 の両方で pin の tsgo と byte 一致）。所有者の判断（2026-11-17）：当面このまま。
- 報告：未投稿（報告候補：(a) 5.5 / 6.0 が受け入れる型で上限に達する、(b) 診断が `--checkers` に依存する、(c) 上限に達した後の
  cache が、無関係な文に TS2344 を作る／消す）。

### 21. decorator の付いた BigInt 名の method で emit が panic する（標準 decorator）

- 見つけた日・場所：2026-11-20、emitter の error message を確かめる 4 行の入力（real project ではない）。
- 現象：class の method 名に BigInt literal を使った入力（`1n() {}`）を、tsgo は診断なしで受け入れる（`--noEmit` は exit 0、
  decorator が無ければ `1n() { … }` をそのまま emit する）。その method に標準 decorator（`experimentalDecorators` なし）を
  付けて `--target es2022` で emit すると、tsgo は panic して exit 2、出力も診断も無い（`--noCheck` の有無に関係なく同じ）：
  `panic: runtime error: invalid memory address or nil pointer dereference` — `ast.IsPrivateIdentifier` ←
  `(*BinaryExpression).computeSubtreeFacts`（`tsc/internal/ast/ast.go:1974`）← `ArrowFunction` ← `PropertyAssignment`。
  decorator の context object に入る `has: obj => <名前> in obj` の左辺が nil のまま合成されている、と stack からは読める
  （transform の code は読んでいない）。JavaScript 版の TypeScript 5.5.4 は、同じ入力を parse の段階で拒む
  （TS1146「Declaration expected.」ほか 3 件）。object literal の `{ 2n: 1 }` は tsgo も TS1539 を報告する。
- 根拠：確かめた binary は pin より新しい tsgo（v7.1-beta、`3e9236361`）。vendored commit aa814927 の binary では未確認。
- 再現：
  ```ts
  declare const dec: any;
  export class C {
    @dec 1n() {}
  }
  ```
  `{ "compilerOptions": { "module": "esnext", "target": "es2022", "rootDir": ".", "outDir": "out", "strict": true }, "files": ["a.ts"] }`
  で `tsgo -p tsconfig.json --pretty false`。
- tsc-rs の扱い：名前の受け入れは tsgo に合わせている（decorator なしの出力と、object literal の TS1539 は tsgo と byte 一致）。
  decorator 付きの emit は panic せず、`tsc-rs: compiler failure: unsupported decorators syntax …` を stderr に出して exit 2
  （出力なし）。合わせる先の出力が tsgo に無いので、この形の transform は未実装のまま。どう扱うかは未決定。
- 報告：未投稿（報告候補：(a) emit の panic、(b) class member の BigInt 名を診断なしで受け入れること自体が意図どおりか）。

### 22. template literal 型の固定部分が単独の surrogate で終わると、surrogate pair で始まる文字列と一致しない

- 見つけた日・場所：2026-12-13、[tsrs 比較の packet](../ts71-perf-tsrs/README.md) の結果 82 の作業で、template literal の一致を
  確かめる入力（real project ではない）。2026-12-14 に検証のセッションが下の最小の入力で再現した。
- 現象：`` `x\uD83D${string}!` `` に `"x😀!"`（UTF-16 では `x`、`D83D`、`DE00`、`!`）を代入すると、tsgo は TS2322 を報告する。
  JavaScript 版の TypeScript 6.0.3 と 6.0.2 は受け入れる（文字列は `x\uD83D` で始まり `!` で終わるので、`${string}` に `\uDE00` が当たる）。
  固定部分が pair の全体（`` `x😀${string}` ``）なら tsgo も受け入れる。
- 根拠：pin の tsgo（aa814927）と npm の `typescript` 7.0.2（native）が同じ 2 件を出す。tsgo の該当 code は読んでいない
  （Go の文字列が UTF-8 で、単独の surrogate をそのまま持てないことによる、というのは推測）。
- 再現：
  ```ts
  type P = `x\uD83D${string}!`;
  const a: P = "x😀!";
  const b: P = "x😀!";
  ```
  `tsgo --ignoreConfig --noEmit --pretty false --strict --target esnext a.ts` は 2 行目と 3 行目に TS2322。
  `node node_modules/typescript/lib/tsc.js`（6.0.3）は同じ引数で診断なし。
- tsc-rs の扱い：tsgo に合わせていない。main は結果 82 の前も後も 6.0 と同じく受け入れる（文字列を UTF-16 の code unit で比べる）。
  合わせるかどうかは未決定。
- 報告：未投稿。
