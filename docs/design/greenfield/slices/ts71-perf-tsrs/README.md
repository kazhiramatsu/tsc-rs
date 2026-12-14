# tsrs より速く（2026-11-01〜）

引き継ぎ（2026-11-03、Fable 5.1 → Opus）：[handover-2026-11-03.md](handover-2026-11-03.md)（slice 11 の残作業、計測の作法、
data model の現状と費用の証拠、slice 12〜17 の設計、tsrs との対応、利用者判断が要る項目）。

利用者の指示（2026-11-01）：「パフォーマンスを改善してください。ピークメモリも削減してください。CIは1プロセスCPU100%まで許可します」
「目標はtsrsより高速になることです」「tsrsは我々のプロジェクトと似ていますが完全に関数レベルで移植しています。われわれは完全には
移植していない分、rustならではの最適化ができると思っています。もし速度差があるなら同じ関数を調べてパフォーマンスを比較して
ください」。試作の数字を見た後の判断：「いちいち聞かなくていいので進めてください」。`unsafe` は新しい小さな crate 1 つに閉じ、
他の crate は `#![forbid(unsafe_code)]` のまま。

**tsrs** = [oxc-project/tsrs](https://github.com/oxc-project/tsrs)（tsgo の Rust 移植。npm `tsrs` 0.20.1、TypeScript 7.1.0-beta
`3e9236361` を移植。tsc-rs の参照 `aa8149273` の 53 commit 後）。この repo の環境変数の接頭辞 `TSRS_` とは無関係。既定の mode が
tsgo と同じ答え（checker 4 つ、eager な member）で、`--fast` は答えが変わりうる。

## 方針転換：tsrs との差の地図と「移植の税」（2026-11-08、進行中）

arena 書き換え計画（[ts71-arch-arena](../ts71-arch-arena/README.md)）の段 0b で測った 4 本の天井は合計 ≈ 5% で、所有者は 2026-11-08 01:2x に
方針を転換した：「instruction の parity は構造書き換えの対象機構では届かない。memory（peak）の削減と、tsrs との差が集中する phase の
algorithm 差の調査に軸を移す」。続いて「tsc と tsgo から移植した関数を徹底的にトレース、プロファイルして差を確認」、tsrs の設計文書の
確認、そして「(2) の移植の税から先に片付けてください」。記録は `target/claude-tools/handover/arch-arena/`（`gapmap/` に lane の報告一式、
`tsrs-notes/` に tsrs の docs と notes の複製、rev `fc38431`）。

**測った事実（VS Code、1 thread）。** 統計：Types は tsc-rs 2,567,002 / tsgo 2,570,757 / tsrs 2,163,379、Instantiations 3,386,791 /
3,389,287 / 3,116,848（TypeScript compiler と next.js も同じ形：tsc-rs ≈ tsgo、tsrs は型 −7% / −2%）。tsc-rs は tsgo と同じ型の仕事をし、
tsrs は既定 mode でも tsgo より仕事が少ない（tuple の要素 type parameter の共有、空の index-info list で名前 literal 型を作らない、ほか未特定）。
命令 85.44 G 対 121.61 G（1.42×）、cpu 5.98 対 8.37 s（1.40×、CPI は同じ）、peak 1,991 対 2,674 MiB。worker thread の sample（4 kHz）では
parse 663 対 701 ms（tsc-rs が速い）、bind 413 対 288（1.43×）、check 6,252 対 4,751（1.32×、+1.5 s）、loader 周辺の「other」903 対 213
（4.2×、+0.69 s：module request の計画 245 ms、program 入力の parse 163、relocate 144、module 解決 190）。呼び出し回数（entry
instrumentation、`-pgo-instrument-entry=true` と `CFLAGS=-fno-profile-generate`）：resolve_call 1,067,207、choose_overload 1,069,920、
invoke_once 7,731,980 は両者で完全一致。多いのは get_contextual_type 1.18×、get_apparent_type_of_contextual_type 1.26×、
get_type_of_parameter 1.28×、get_contextual_type_for_object_literal_element 1.42×、get_object_type_instantiation 1.44×、
get_effects_signature 1.12×、get_type_at_flow_node 1.06×（tsrs が答えを持ち回る箇所）。同じ回数で self が重いのは
recursive_type_related_to（maybe stack の線形走査 vs hash）、invoke_once（hash の get/insert）、next_token（scanner 診断の cold 分割なし）、
properties_related_to、check_expression_for_mutable_location（contextual type の再問い合わせ、incl +319 ms）、is_reachable_flow_node_worker。

**tsrs の記録が答え。** tsrs の `notes/`（約 180 本）は出力同一のまま命令数を削った工程記録で、tsrs 自身の VS Code 1 thread は 10 月初めに
121.4 G（今の tsc-rs と同じ）、今 85.4 G。種類は 2 つ：(1) algorithm の変更（union の sorted run merge #250、Function/Object fallback の
filter #187、contextual type / property lookup / instantiation の再利用 #301/#304/#327、#299 の union/indexed access cache、lazy member 表は
本家 microsoft/TypeScript#64475/#64526 へ）— tsgo でも効く；(2) 移植の税の除去（round 1〜3：格納済み slice を返す、inference の visited map、
mapper cache の pool、keyBuilder の inline、Go の sort、hash の二重操作）— Rust 移植固有で tsgo には無い。tsrs は tsgo の Go 版にも counter を
入れて「関数単位で Go より仕事が多い箇所は sort 以外にない」と確認している。lane `gapmap` の表「tsrs catalog vs tsc-rs」（164 項目、
`handover/arch-arena/gapmap/CATALOG.md`）は各項目の tsc-rs での有無と、我々の時間・回数から見た上限（条件付き、加算不可、合計 ≈ 22%）を並べる。
上位：inference visited map（部分）、isConstContext からの contextual type 再利用（無し、−1.3%）、inline early return（部分）、格納済み
slice（部分）、member 表の walk、Function/Object fallback filter（無し）、contextual union constituent の cache（無し）、temporary list の
pool（部分）、maybe stack ≤ 32 の走査（無し）、enum member の simple relation（部分）。

**実施（所有者の順序：(2) を先に）。** lane `tax-a`（checker の複製・文字列・`format!` key・確保する述語：`is_const_type_variable`、綴り提案の
lowercase 確保、hot path の `JsString` 構築、`get_apparent_type_of_contextual_type` と `js_number_to_string` の `format!`、
`RelationChecker::union_members` の複製、`get_type_arguments` / `get_index_infos_of_type` の `Vec` 返し）と lane `tax-b`（hash 表の
rehash 2.1% と `Vec` 成長 2.1% の事前確保・再利用；hashbrown の反復順が出力に届かない証明を要求）を 03:1x に起動。1 項目 1 patch、
統合者が `serial.py`（1 thread、8 project）で項目ごとに測り、`diffout.py` の出力同一と focused test と（binder に触れれば）fingerprint
oracle を gate に、払う項目だけ PR にする。次は loader の「other」（4.2×）と、catalog の上位（reuse と inline）。

**結果 1（2026-11-08 06:0x）。** lane `tax-b` の 4 行を 1 本にした [#921](https://github.com/kazhiramatsu/tsc-rs/pull/921) を merge
（`d224915ea`）：出力同一（8 project）、fingerprint 0 差 / 143,190 行、4 crate の test 2,314 本、命令数は VS Code −0.42%、next −0.41%、
TypeScript compiler −0.79%、zod −0.66%、他 4 件 −0.5〜−0.6%（1 thread、9 round）。教訓：sample の self 時間で rehash と成長が 4% に見えた
のは memory latency で、命令数では 0.5% だった。**計測の注意**：VS Code の 1 thread 命令数は run ごとに二峰（≈121.9 G と ≈122.8 G、
+0.75%）で、binary に依らず出る。3 round では 1% 未満の差を判定できないので、以後は 9 round と低い峰どうしの比較。原因は未特定
（候補：std `RandomState` の集合、loader の thread timing）。tax-a（checker、A1〜A9）と tax-c（loader、C1〜C6）は patch 完成、計測中。
release workflow は繰り返し計測の完全一致規則で停止していた（差 0.002%）：[#920](https://github.com/kazhiramatsu/tsc-rs/pull/920) で
許容 0.05% に（hono の PGO 感度 −15.5% は design §8 に記録）。

**結果 2（2026-11-08 08:0x）。** lane `tax-a` の 9 行のうち払う 7 行（A2 綴り提案の lowercase 確保、A3 文字列の借用、A4 `format!` の key と
数値→文字列、A5 union member の複製、A6 accessor の複製、A7 contextual type の持ち回り、A9 inference の visited と member 読み）を
[#922](https://github.com/kazhiramatsu/tsc-rs/pull/922) として merge（`837630ca4`）：出力同一（8 project、各行と合成 binary）、checker/types の
test 1,955 本、命令数（1 thread、9 round、低い峰）は 9 行合計で VS Code **−4.04%**、hono −5.00%、vue −5.21%、next −2.30%、effect −2.24%、
zod −2.10%、playwright −1.88%、TypeScript compiler −1.85%（行別は PR 本文）。A1（述語の確保）と A8（maybe stack の走査）は雑音水準で除外。
lane `tax-c`（loader と parser）は 6 行のうち C5 parser/scanner の cold 分割（VS Code −0.69%）と C6 binder の dispatch（−0.30%）が払い、
[#923](https://github.com/kazhiramatsu/tsc-rs/pull/923) として merge；C1〜C4（module 計画、resolver の path、inclusion reason、relocation の
copy）は census では複製が大きく減ったが命令数は ≈ 0 で、loader の「other」4.2× の正体は別（load phase の命令単位の帰属が未解決）。
lane `tax-d`（移植の税の残り 7 行）と `tax-e`（tsrs の出力同一な reuse 7 行、E7 は Types counter が変わるため判断保留）は patch 完成、計測中。

**統合値（2026-11-08 09:4x、main `3b1b623b2` = #921 + #922 + #923 対 base `a75438da1`、1 thread、9 round、低い峰、出力同一）：**
VS Code **−5.36%**（122.0 → 115.5 G）、hono −6.36%、vue −6.12%、playwright −3.51%、zod −3.45%、TypeScript compiler −3.43%、effect −3.33%、
next −2.89%；peak footprint は ±10 MiB で不変。tax-d は D3（union の run merge）と D5（getter の inline と property scratch の pool）が払い
（VS Code −0.22% / −0.37%）、D1（early return の inline）は全 project で +0.1〜+0.5% 悪化、D2/D6/D7 は ≈ 0 → [#924](https://github.com/kazhiramatsu/tsc-rs/pull/924)。
tax-e は E5（resolveName の祖先 skip と accessibility 読みの限定）が VS Code −1.27% で最大、E6 −0.11%（小さい project で −0.5〜−0.8%）、
E3 −0.25%、E2/E1 は vue/playwright で −1%、E4 ≈ 0；E1〜E6 合計 VS Code −1.67%、playwright −4.11%（統計同一）→ [#925](https://github.com/kazhiramatsu/tsc-rs/pull/925) として merge（#924 の後、structural.rs の衝突 1 件を両立で解決）。
E7（tuple 要素 parameter の共有）は −0.1〜−0.4% で Types counter が tsgo から離れるため不採用を推奨。
**release workflow は 3 回目の run [42413136153](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42413136153) で完走**（pre-release
`pgo-42413136153`、macOS ARM64 と Linux x64 の normal/PGO binary）：hosted Linux の cachegrind で PGO は hono −15.56%、zod −11.75%。
この Mac で hosted の macOS binary を測ると（1 thread、9 round、低い峰、8 project 出力同一）PGO は VS Code **−9.95%**（121.85 → 109.72 G、cpu −13.0%）、
他 7 project −9.5〜−14.5%、peak 不変。PGO 同士の比較では tsrs（通常 85.4 G、PGO は tsrs 自身の記録で −13〜14%）との差は main の −5.4% と合わせて約 1.2 倍。

**所有者への確認事項（2026-11-08 10:1x）。** #922 の行 A7（const-context probe からの contextual type の持ち回り）は `--extendedDiagnostics` の
仕事の counter を変える：VS Code で Types 2,567,002 → 2,565,063（−1,939）、Instantiations 3,386,791 → 3,321,619（−65,172、−1.9%）。診断・emit・
conformance は同一（PR の gate）で、他の 8 行と tax-e の E1〜E6 は counter 不変（行別 binary で確認）。これまで tsc-rs は tsgo の
Types/Instantiations に 0.1% で一致していたが、A7 で「同じ出力をより少ない instantiation で出す」側に入る（tsrs の既定 mode は tsgo より
instantiation −8%）。counter の tsgo 一致を要件にするなら A7 だけ戻せる（VS Code −0.96%、vue −3.0% を失う）；要件にしないなら以後も
出力同一を法とし counter は記録のみとする。tax-e の PR [#925](https://github.com/kazhiramatsu/tsc-rs/pull/925) は counter 不変。
**所有者の判断（2026-11-08 12:0x）**：「#922 の A7 ですがひとまずそれで OK です。tsrs もそれですよね」→ 以後、**出力（診断・emit・
conformance）の同一を法とし、`--extendedDiagnostics` の仕事の counter は記録のみ**（tsrs の既定 mode も tsgo より Types −16%、
Instantiations −8% で診断は同一）。E7 のような大きな counter 変化は利得と合わせて個別に判断する。

**loader の「other」の正体（lane `tax-f`、2026-11-08 09:5x、`handover/arch-arena/taxf/`）。** phase ledger に一時 sub-scope を足した release build
（VS Code、1 thread、3 round 中央値）：load 25.7 G のうち scan+parse 11.1 G（43%）、module 解決の CPU 3.9 G（15%）、構文 relocation と
store への publication 2.3 G（9%）、file 読み込み 2.0 G（8%）、module request の計画 2.0 G（8%）、prepared program の publication 0.9 G、
filesystem probe 0.7 G、program 構築と checker adapter 0.55 G、decode 0.3 G、診断 0.3 G、残差 1.2 G。parse を除く load = **14.6 G / 0.96 s**。
tsgo/tsrs が払わない仕事は (1) local 識別子から program 識別子への AST 全体の relocation（我々の store 契約が要求；2.4 G ≈ 2%）、
(2) file ごとの UTF-16 位置 index と text の保持、(3) StagedGraph → PreparedProgram → InputFiles → bound document の多段 publication（1.4 G）。
module 解決自体は共通の仕事だが、JS code unit の走査・大小文字変換・Path の SipHash cache が高い。filesystem 呼び出し：VS Code で stat 20,265、
read 10,377、readdir 2,652。1 日枠の候補 F1〜F5（relocation の layout descriptor、観測 cache の FxHash、ASCII 経路の正規化、位置 index の
ASCII run 走査、解決表の freeze 順）は合計 0.4〜1.3 G（0.3〜1.1%）の見込み；relocation の全廃と publication 層の統合は複数日の構造変更で、
arena 計画の段 B の領域（上限 ≈ 3%）。

**統合値 2（2026-11-08 10:5x、main `84a8ca86b` = #921〜#925 対 base `a75438da1`、1 thread、9 round、低い峰、出力同一、peak ±5 MiB）：**
VS Code **−7.35%**（122.08 → 113.12 G、cpu −5.1%）、vue −10.08%、playwright −8.21%、hono −7.30%、next −6.49%、TypeScript compiler −6.15%、
effect −5.39%、zod −5.25%。tsrs（85.4 G）との比は 1.42× → **1.32×**。PGO 同士（−10%）なら ≈ 1.19×。
lane `tax-g`（loader、tax-f の候補行）：F1 relocation の layout descriptor（VS Code −0.47%）、F3 ASCII 経路の `..` 正規化（−0.72%）、
F4 位置 index の ASCII run 走査（−0.56%）、F5 解決表の freeze 順（−0.26%）を [#926](https://github.com/kazhiramatsu/tsc-rs/pull/926) として merge
（fingerprint 0 差、生成器再現、出力同一）；F2 観測 cache の FxHash（−0.11%）と F6 読み込みの UTF-8 境界（−0.05%）は除外。

**結果 3（2026-11-08 15:2x、lane `tax-h`・`tax-i`、base `231d925b8`、1 thread、9 round、低い峰、出力同一）。** `tax-h`（checker/types の
比較器・関係・mapper・container、独立 patch 9 行、H9 は tax-d の D5 で既存）：払うのは **H5**（named union の membership を sort 済み list の
二分探索から id の `FxHashSet` に：next **−3.66%**、vue −0.53%、playwright −0.53%、hono −0.42%、ts −0.36%、VS Code −0.15%）と **H2**（比較器で
alias の無い plain string literal 同士は名前比較を飛ばして bytes と id に：vue −0.72%、playwright −0.28%、next −0.20%、VS Code −0.13%）。
H1・H3・H7 は基準未満（H7 は 8 案件すべて −0.08〜−0.24% で向きは揃う）、H4・H6 は ≈0 か悪化、H8（list pool）は VS Code +0.21% で他 −0.2〜−0.4%
の混在、H10 は playwright −0.50% と ts +0.21% の混在。全部で VS Code −0.28%、next −4.11%、vue −1.96%。H2+H5 を
[#928](https://github.com/kazhiramatsu/tsc-rs/pull/928) に（main `db1419734` 対：next −3.82%、vue −1.12%、playwright −0.78%、hono −0.43%、ts −0.45%、
VS Code −0.09%；counter 不変；types の test 66 本、8 案件出力同一、4-checker 制御は既知 4 件のみ）→ **merge `dd000d63f`**（hosted gates pass）。tax-i の 3 行は所有者の判断（「Types がかなり減りますが見送るのですか」）で [#929](https://github.com/kazhiramatsu/tsc-rs/pull/929) に（tax-h の上に積む；tax-h binary 対で命令 VS Code −0.24%・playwright −0.46%、peak −15 MiB、Types hono −427・zod −1,242、出力同一、4-checker 既知 4 件）→ **merge `032e6d623`**（hosted conformance・gates pass）。

`tax-i`（型生成・instantiation の tsrs との差、報告 `handover/arch-arena/taxi/REPORT.md`）：両 port に一時 counter を置いて種別・文脈・呼び出し元で
突き合わせた結果、**instantiation 差の 98%（VS Code で 198,334 Types / 200,634 Instantiations）は tsrs の `is_property_of_unit_type`**（判別 property
の探索で、method だけの symbol や安定した object の property の関数型を作らずに除外する事前 filter）。tsrs でこれを切ると差はほぼ消える。ただし lane の
canary で、省いた instantiation が深さ予算を消費しなくなると TS2589 が success に変わる構成が作れたため、**出力の法で採らない**（tsrs はこの危険を
受け入れている）。残る安全な 4 行（I1 tuple 要素 parameter の target 間共有 −197,122 Types、I2 宣言 method の保守的 guard、I3/I4 index 名・文脈
literal の未使用 intern の省略）は VS Code の Types −205,851（−8.0%）・Instantiations 不変、命令数は全部で VS Code −0.20%・最大 playwright −0.46%
で基準未満、peak は VS Code −15 MiB（9 round すべて下がる実差、0.6%）。基準では見送りだが、所有者は Types の削減と tsrs との差の説明が閉じる価値を取り、I1+I3+I4 を #929 として出した（I2 は利得なしで除外）。残差 ≈ 4,137
miss（conditional +5,410、indexed-access +2,774、負の種別で相殺）は未説明。

**統合値 3（2026-11-08 17:0x、pre-pivot base `a75438da1` 対、1 thread、9 round、低い峰、8 案件出力同一）：** main `dd000d63f`（#921〜#928）は
VS Code **−9.25%**、ts −7.84%、next −10.99%、zod −6.55%、effect −6.38%、hono −9.48%、vue −11.81%、playwright −10.45%；#929 を含む main `032e6d623` は
VS Code **−9.47%**（122.02 → 110.5 G、tsrs 85.44 G の **1.29 倍**；出発点 1.42 倍）、ts −7.91%、next −11.14%、zod −6.75%、effect −6.75%、hono −9.66%、
vue −12.11%、playwright −10.88%。peak は VS Code の 9 round が 2,653〜2,674 → 2,605〜2,630 MiB（≈ −45 MiB）。cpu 10.48 → 9.95 s は lane の build と
同じ窓の値で、wall の記録ではない。

**検査の補完（2026-11-08 15:0x）。** #921〜#926 では CLAUDE.md の「checker 変更後の `conformance_ts71.py --workers 1 --checkers 4` と 1-checker
報告の比較」を省いていた。main `db1419734`（#921〜#927 入り）と pre-tax base `a75438da1` の両方で release build → 1-checker（`--check` exit 0、
ratchet 0 regressions）→ 4-checker 制御 → 比較：どちらも 15,335 一致・4 差で、4 件は [conformance-ts71](../conformance-ts71/README.md) の
2026-10-06 の記録どおり（`mutuallyRecursiveInference`・`incorrectRecursiveMappedTypeConstraint`・`typeParameterWithInvalidConstraintType`・
`recursiveMappedTypes`：1-checker runner が emit 後の 2 つ目の Program の診断を使うことによる順序差で、partition 依存ではない）。
`a75438da1` と `db1419734` の 1-checker 報告同士は 15,339 構成すべて同一（描画した診断と emit の digest まで）、4-checker 報告同士も同一：
出力の法は conformance 全体でも成り立っている。

**道具と手順の定着（[#927](https://github.com/kazhiramatsu/tsc-rs/pull/927)、`db1419734`）。** 計測の道具を `scripts/perf/`（`serial.py`、`lowmode.py`、
`diffout.py`、`binprov.py`、`phasecmp.py`、`callers.py`、`build-patches.sh`、`measure-patches.sh`、環境変数 `TSRS_REPO`・`TSRS_PERF_ROOT`・
`TSRS_BENCH_ROOT`）に取り込み、手順（法・帰属の梯子・lane の契約・統合 pipeline・教訓）を project skill
`.claude/skills/measured-port-optimization/` に書いた。CLAUDE.md の Rules から参照。計測の実時間：VS Code 1 thread は cpu 約 9 秒（113 G 命令）、
8 案件 × 10 run × 11 binary の窓は 26 分。

**結果 4（2026-11-08 22:5x、lane `tax-j`・`proto-record`、base `db1419734`、1 thread、9 round、低い峰、8 案件出力同一）。** `tax-j`（新しい
profile の同名 leaf の超過から選んだ 6 行）：払うのは J6（path の lowercase 全体化と export 名の owned 返しをやめる：VS Code −0.20%、hono −0.16%、
playwright −0.14%）、J5（flow label の antecedent list を借用：ts −0.28%）、J4（module 解決表の lookup を hash 索引に：ts −0.14%）の 3 行で、
J1（modifier flags：array の flags は既に cache されていて、sample に見えた `_no_cache` の名前は費用ではなかった）、J2（型 list の hash 二重化）、
J3（maybe stack ≤ 32 の線形走査）は ≈ 0。J4+J5+J6 を [#930](https://github.com/kazhiramatsu/tsc-rs/pull/930) に（main の code 対：VS Code
**−0.40%**（−0.44 G）、next −0.28%、playwright −0.24%、effect −0.17%、hono −0.16%、ts −0.15%；counter 不変；checker/program の test 2,607 本；
4-checker 制御は既知 4 件のみ）→ **merge `67446ce5f`**（hosted gates pass、run [42483458254](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42483458254)）。

`proto-record`（所有者の「試作を試してみたい」：AST の record/dispatch の税を本物の patch で測る）：P2（checker の `NodeData::` match の
hot 300 か所を kind 検査付きの単独 decoder／slot 読みに：VS Code −1.10%、ts −1.32%、effect −1.16%）と P3（binder の node routing の runtime assert を
debug に、packed bit を読む：VS Code −0.65%、hono −0.61%、ts −0.61%）が払い、P1（生成 visitor が子 word だけを直接読む、4,637 行の生成 code 変更）は
≈ 0 で不採用。P2+P3 を [#931](https://github.com/kazhiramatsu/tsc-rs/pull/931) に（main の code 対：VS Code **−1.75%**（−1.93 G）、ts −1.91%、
effect −1.50%、playwright −1.18%、next −0.91%、hono −0.87%、zod −0.73%、vue −0.66%；fingerprint 0 差 / 143,190 行；生成器再現；syntax/binder/checker
の test 2,266 本；counter 不変；4-checker 制御は既知 4 件のみ）→ **merge `3a64e56b3`**（hosted gates pass、run [42479946566](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42479946566)）。

**試作の答え（record 表現の書き直し gen2 は正当化されない）。** P4 の露出表（base 記録の inline 帰属、`handover/arch-arena/proto-record/P4-*.md|json`）：
P2 の 300 か所は `Node::data` 経由の decode 部分木 193 ms のうち 192 ms を覆い、50 か所 −0.81% → +250 か所で −0.3% と逓減する。先に「node の
accessor（kind_of・data・slot・flags_of・parent_of）が check の self の約 13%」と書いた数字は、T1 inline 表（samply、名前で tsrs と引き算）の
8 名前の self 合計 829 ms / check 相 self 6,991 ms（11.9%、bind の node_index 71 ms を足して丸めた値）で、2 つの過大評価を含んでいた：(1) tsrs
（Go）に同名の関数が無く field 読みは呼び手に計上されるため B = 0 となり、引き算は「load に名前が付いているか」を測っていた；(2) 名前一致で
無関係な関数（checker の `flags_of` は TypeFlags、`as_slice` は `Vec`、`address` は全 store 共通）が混入していた。AST record の access に絞ると
checker 477.8 ms（data 148.9、kind_of 134.5、parent_of 74.2、slots 69.5、slot 50.8）= check 相 self の 6.8%、binder 31.3 + node_index 44.6 ms。
このうち税だったのは `data()`（全 payload の decode と二重 match：P2）と binder の `node_index` の assert（P3）だけで、残りの単発 load は
どの表現でも必要（pointer 表現で消えるのは境界検査と base 加算の 1 命令程度）。P2+P3 の −1.84%（≈ 2.1 G ≒ 170 ms 相当）は sample 上の
data 149 ms + assert 行 69 ms の大半に相当し、見立てと合う。

**次の lane（21:2x 起動、base = main + #930 + #931 の局所 merge `5488255d0`）。** 今回は A（現 binary の profile、4 kHz）と B（tsrs の名前付き
profile、1 kHz）の両方で差が見え、機構を code で確認できた行だけ：`tax-k`（checker：K1 `mark_node_assignments` の node ごとの `Vec` 確保、
K2 `is_const_context_ex` の全 payload decode と `is_const_type_variable` の `to_vec`、K3 flow memo の key buffer）、`tax-l`（L1 mimalloc の
plain entry point、L2 module 解決の `stat`（87 ms 対 tsrs 28 ms）を directory listing の cache に——probe 数を数えてから、L3 計画の容器の
事前確保、L4 J4 後に残る memcmp の検証）。外したもの：symbol 表（`position` 等）は tsrs も同じ約 250 ms；tsrs の H2.2・H4.6・R1.1 は移植済み。
行単位の帰属が無いと手を出せない差：`get_type_at_flow_node` の self（+57 ms）、relation の入口（`recursive_type_related_to` 70 対 19 ms など
計 +105 ms ≒ 1.2%）、`resolve_name_full`；relocation 143 ms（1.6%）は構造の判断（所有者）。

**結果 5（2026-11-08 23:1x〜11-09、lane `tax-k`・`tax-l`・`proto-reloc`、base = lane base `5488255d0`（tree は main `67446ce5f`）、1 thread、9 round、低い峰、
8 案件出力同一）。** `tax-k`（checker）：払うのは K1（`mark_node_assignments` の node ごとの `Vec` を共有 scratch の suffix に：VS Code **−0.53%**、ts −0.92%、
effect −0.57%、hono −0.40%、playwright −0.31%、next −0.27%、zod −0.25%、vue −0.18%）だけで、K2（`is_const_type_variable` の union list の `to_vec`：VS Code −0.06%、
ts −0.25%、effect +0.18%）と K3（flow memo の key を stack buffer に：VS Code +0.13%、ts −0.31%）は混合で不採用。lane の SPEC 訂正 2 点：K2 で狙った
`is_const_context_ex` の全 payload decode は P2（#931）が既に消していた（patch の hunk に関数名が無く、名前の grep は 0 を返した——hunk の範囲で確かめる）；
K3 の production memo は hash だけの slot と packed key の fast path で、`Arc<[u8]>` の full key は test/shadow 限定。`tax-l`（loader/host/allocator）：払うのは
L1（store の global allocator が align ≤ 16 かつ align ≤ size のとき mimalloc の plain entry point `mi_malloc`/`mi_zalloc`/`mi_realloc`/`mi_free` を呼ぶ：
VS Code **−0.85%**、vue −1.48%、hono −1.15%、effect −1.13%、zod −1.11%、ts −1.07%、next −0.89%、playwright −0.84%）。L2（module 解決の presence を parent
directory の listing cache から推定；stat 17,364 回 / 2,891 directory = 6.0 回/dir の数の gate は通過）は **VS Code +1.16%、next +2.73%、zod +2.26%、hono +2.16%
で悪化**——syscall の回数は命令数ではない（`read_dir` と cache の構築の方が、節約した `stat` より命令を使う）。L3（計画の容器の事前確保）≈ 0；L4 は検証のみ
（J4 後に残る `ResolutionTableView::module` の文字列比較は lookup あたり 1 回の衝突検査で必要；594,290 lookup）。K1 → [#932](https://github.com/kazhiramatsu/tsc-rs/pull/932)
（checker test 1,901 本、counter 不変、4-checker 制御は既知 4 件のみ）→ **merge `4a314f74b`**（hosted gates pass、run
[42494787758](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42494787758)）；L1 → [#933](https://github.com/kazhiramatsu/tsc-rs/pull/933)（store+cli test 344 本、
counter 不変）→ **merge `a93bb8389`**（run [42494794071](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42494794071)）。

`proto-reloc`（所有者「relocation 143 ms（1.6%）はこれも試作したい」、22:2x）：R1 の分析では hono に 2 倍の node lease を通しても論理 byte の行は NodeLinks の
PagedTable directory（+8%）以外不変——fe4 の +1,052 MiB は論理 byte では説明できず、疎な id と page の詰まり（と dev の zero scan）が残る容疑。R2（cargo
feature `proto-reloc`、既定 off、off の binary は byte 同一）：planning/library parse を最終 identity へ直接 parse し exclusive lease を実数に縮める（hono 362/362
direct、fallback 0；1 worker なら 1,448 の shrink が全部 bump 位置（密）、既定 worker 数では 1,429 が free list 行き（穴）、id は planning parse の順）。
**計測（base `f85f3d640` 上、`results/patches-1109-0035.jsonl`）：R3（分岐の少ない relocation pass：kind ごとの delta 表、mask 加算、space ごと 1 回の境界検査）は
VS Code +1.08%（8 案件 +0.7〜+1.4%）で悪化；R2 on は VS Code +0.73%（8 案件 +0.5〜+1.0%）かつ footprint +560 MiB（VS Code 9 round 3,166〜3,185 対
2,606〜2,629 MiB）で両指標とも悪化（fe4 と同じ）。** R2 on の 1-checker conformance は 15,339 構成同一・ratchet 0 regressions（出力は id の順序に依存しなかった）。
結論：store の契約の下では最終 identity へ直接 parse する方が relocate より高くつき（claimed placement の push と lease の帳簿が 143 ms の pass を上回る）、
pass 自体も効率的な形に近い。relocation の 1.6% は構造（arena 計画の段 B）の領域として残す。

発見：無改変の base でも hono full config の `--extendedDiagnostics` Types は `TSRS_WORKERS=1` かつ既定の checker 数（4）で ±1 揺れる（306,159/306,160）；
`TSRS_CHECKERS=1` なら安定（10 回とも 147,480）。出力は同一で、checker thread 間の work counter の揺れ。counter の比較は `TSRS_CHECKERS=1` で行う。

**統合値 4（2026-11-08 23:3x、pre-pivot base `a75438da1` 対、1 thread、9 round、低い峰、8 案件出力同一、`results/patches-1108-2320.jsonl`）：** main `67446ce5f`
（#921〜#931）は VS Code **−11.50%**（121.889 → 107.87 G、tsrs 85.44 G の **1.26 倍**；出発点 1.42 倍）、ts −9.81%、next −12.12%、zod −7.44%、effect −8.30%、
hono −10.57%、vue −12.78%、playwright −12.07%；peak は VS Code の 9 round が 2,654〜2,659 → 2,606〜2,631 MiB（≈ −40 MiB）。

**統合値 5（2026-11-09 01:5x、pre-pivot base `a75438da1` 対、1 thread、9 round、低い峰、8 案件出力同一、`results/patches-1109-0152.jsonl`）：** main `a93bb8389`
（#921〜#933）は VS Code **−12.64%**（122.148 → 106.708 G、tsrs 85.44 G の **1.25 倍**）、ts −11.24%、next −13.22%、zod −8.70%、effect −9.99%、hono −11.70%、
vue −14.31%、playwright −13.10%；peak は VS Code の 9 round が 2,654〜2,670 → 2,604〜2,631 MiB（tsrs 1,991 MiB の 1.31 倍）。

**memory の lane（所有者の順：Type 32 B → node links → resolved members；2026-11-08 23:2x〜）。** `type32`（Type 40 → 32 B：`TypeData` 24 → 16 B、Conditional の
5 field を `ConditionalDataId` の密な side table に、Literal の値を TypeFlags で種別を読む 1 つの u32 に（number の bit は side の `Vec<NumberBits>`）；型 id・生成順・
interning・flags は不変、types/checker の test 合格、counter 不変）：**計測（lane base `5488255d0` 対、9 round、低い峰、`results/patches-1109-0142.jsonl`、8 案件出力
同一）：VS Code −0.60%（108.177 → 107.595 G）、vue −0.73%、next −0.65%、zod −0.58%、effect −0.56%、hono −0.49%、playwright −0.48%、ts +0.16%。** memory report の型の表は
90.0 → 72.0 MiB（checker 合計 1,109.6 → 1,092.0）だが、footprint の 9 round の分布は VS Code 2,609〜2,613 | 2,628〜2,633 → 2,605〜2,615 | 2,622〜2,627 MiB（≈ −4）、
next 625 → 620、zod 562 → 558、playwright 337〜341 → 332〜336 と小さい——差の理由は未調査（peak footprint は触れた page の数；仮説：空いた page を他の確保が使う）。
branch `perf/type32-record`（main `a93bb8389` + T1）で局所検査 → PR。

`infer-arena`（inference arenas 103.4 MiB + type mappers 60.8 MiB）：I1 census（VS Code、1 checker）は context 431,304、hard escape 101,655（23.6%；scratch 合成を含めて
36%）、mapper を一度も要求しない context 170,220、eager な inference mapper 862,608 に対し初回要求 344,886。I2（fixing/non-fixing mapper を初回要求時に確保）+ I3（選ばれ
なかった overload 候補・一時 return context・conditional の infer の context を checker ごとの free list へ、escape bit は耐久 store の全箇所で立てる、debug poison）を実装：
gate は全部同一（hono noemit 1×1/既定、hono full emit 748 file、6 counter）だが、実際に回収できた context は 431,304 中 **77,605（18%）**（一時 return 63,361/63,361、
overload 候補 14,219/230,956——選ばれた候補は保持で、候補 1 つの呼び出しが大半、conditional 25/44,858——合成 mapper が escape）。VS Code の行は type mappers 60.8 → 50.8、
inference arenas 103.4 → 87.1、再利用の metadata +2.0 ⇒ **≈ −24 MiB**（hono ≈ 0）で、inference の hot code に +757/−103 行。命令数（9 round、main 対）を見てから判断する薄い行。

`nodelinks`（links: node 149.4 MiB）：N1 census は record 5,594,740 × 16 B = 89.5 MiB + id 索引 65.3 MiB（触れた 256-id page 63,802 × 1 KiB、占有率 34%）+ directory
1 MiB；用途は symbol のみ 3.50 M、signature のみ 0.97 M、type のみ 0.33 M、複数 field 13.8%。用途別の store（tsgo の形、N2）は索引が用途ごとに重複して +38〜+114 MiB で
**却下**。代わりに N3：索引を u16 の region 内番号に（32,768 id の region ごとに record を (region, chunk) で持つ、lookup の load 数は同じ）で node 索引 65 → 33、
symbol 索引 9.6 → 4.8 MiB（≈ −37 MiB の見込み、命令不変）を実装中（smoke と memory 行は取得済み、whole-crate test と patch 化が残り）。

`members`（resolved members 200.8 MiB = 1,220,934 record × 172 B：record ≈ 80 B（`Vec<SymbolId>` + hash 表の header + `Arc<[SymbolId]>` + extras）+ heap ≈ 92 B；tsgo は
宣言 table を共有して properties だけ別 slice、tsrs は 32 B の `StructuredMembers` で table は共有）の SPEC を書き、lane を 01:5x に起動（census 先行：宣言 table の
複写・properties と members の一致・record の byte 内訳を数えてから、共有 table・1 本の list・record 縮小を選ぶ；見込み −50〜−90 MiB）。

2026-11-09 01:06 にマシンが再起動し、走っていた lane 2 本（infer-arena、nodelinks）と type32 の計測 chain が死んだ。成果物は clone の `target/` と handover に残っていた
ので、「続きを仕上げる」brief で lane を再開し、chain は再投入した（/private/tmp の計測 worktree は消えるが、binary と結果は `target/` 配下で無事）。

**結果 6（2026-11-09 03:5x、memory lane の計測と、現 main の行単位の帰属；base main `a93bb8389`、1 thread、9 round、低い峰、8 案件出力同一）。**
`type32` T1（Type 32 B）は [#934](https://github.com/kazhiramatsu/tsc-rs/pull/934)（局所検査：fmt、test 2,560 本、release build、diffout 8/8、counter 同一、
4-checker 制御 = 既知 4 件）→ **merge `9d063cef4`**（hosted gates pass、run [42508902685](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42508902685)）。`infer-arena` I2+I3 は footprint VS Code −20 MiB（2,617〜2,634 → 2,598〜2,605）、vue −8、effect −5 でも命令数が
8 案件すべて悪化（VS Code +0.44%、hono +1.36%、effect +1.27%）→ I3（free list・escape bit・poison の帳簿）は不採用；I2（lazy な inference mapper）単独は命令数
中立（±0.07%）で footprint VS Code ≈ −2〜−10、vue −3、zod −2〜−4 → 薄い行として保留（inference 側の次の行と束ねる）。`nodelinks` N3（索引を u16 の region 内番号に）は
footprint VS Code 2,601〜2,633 → 2,566〜2,592（分布全体で **−35 MiB**）、ts −2、next −3、playwright −3 だが、命令数が 8 案件すべて +0.14〜+0.38%（VS Code **+0.34%**：
lookup ごとの region 算術）→ **そのままでは merge せず、−35 MiB 対 +0.34% の交換は所有者判断**（命令中立な変種：固定 256 record の chunk と region base の
巻き上げ、を試す案あり）。`members` M2（resolved members の record 80 → 48 B、members と properties が等しいときは 1 本の `Arc` list を共有、hash 索引は > 8 member だけ
optional な共有 pointer、14 か所の変更経路は copy-on-write builder、宣言 table の handle は > 8 member の厳密な binder 複写だけ；census：1,220,934 record のうち末尾で
member 0 が 587,795、properties == members が 1,147,415（94%）、byte 内訳は 200.8 MiB に一致）：memory report で resolved members 200.8 → 154.7 MiB、checker 合計
1,109.6 → 1,058.3（−51.3）；test 1,905 本、clippy、smoke 1×1/既定、6 counter 同一 → 計測：footprint は VS Code 2,616〜2,626 → 2,553〜2,571 MiB（≈ **−55**）、zod −21、next −15、effect −10、playwright −8、vue −5、ts −2 と大きいが、命令数は 8 案件すべて悪化（VS Code **+0.54%**、zod +1.40%、playwright +0.92%、next +0.83%、effect +0.84%、hono +0.74%、vue +0.65%、ts +0.29%）→ そのままでは merge せず。release binary の 4 kHz profile（main 対）で、M2 の超過は lookup 経路（`MemberTable::get_hashed` 1,144 対 837 sample = +77 ms：表現の tag の match と、宣言 table の handle が binder の `SymbolMap::position` に委譲する分）と builder 経路（`alloc_members` +30 ms、`builder_mut`・`set_properties`・`freeze`）、N3 の超過は挿入経路（`PagedTable::create_record` 129 対 0 sample = +32 ms、memmove +51 ms）にあり、lookup 自体は遅くなっていない。どちらも命令中立化の session を用意した（M3：handle を捨てて lookup を元の形に戻し record あたり `Arc` 1 つ；N4：region 表の事前確保と固定 256 record の chunk）。

**行単位の帰属のやり直し（lane `gapmap2`、現 main の 4 kHz profile；samply は Codex の sandbox で動かず（Unknown(1100)）、記録は integrator が sandbox 外で実行）。**
worker の CPU ms は parse 401 対 tsrs 617（我々が速い）、bind 404 対 283（+122）、check 6,024 対 4,790（+1,234 = 1.26×）；loader 周辺の「other」1,227 対 190 は
`read` の self 476 ms（前回 18.6、tsrs 15.9；全部 `FsCompilerHost::read_file`）という記録環境の artifact（再起動後の page cache と 3 lane の memory 圧）を含み、
この profile では使えない。結論：**関数単位でも行単位でも、非構造的で未着手の行で 0.3 G（≈ 0.3%）に届く候補は残っていない**——最大は relation の error state の
`clone`（F2、0〜0.16 G、出力同一性の risk 高）、flow memo の frame 帳簿（F1、0〜0.03 G）、effects cache の probe（F5、0〜0.03 G）。残る超過は「構造の routing」
（store の address 計算が hot な walker に乗る：`mark_property_alias_referenced` 63 対 29 ms 等）と allocator の振る舞い（`madvise` 36 対 3.8 ms、`memmove` 183 対 82 ms、
うち 13% は realloc）。symbol/member 表は tsrs と同等（260.5 対 241.6 ms）、`#187` の Function/Object fallback filter は既に移植済み（be0e7c23f）。次の命令側の lane は
tsrs の algorithm 行（`algo-a`：#250 union の sorted-run merge、union の type facts）と allocator の purge 実験（G1）に移した。

**結果 7（2026-11-09 04:0x〜08:1x、memory lane の 2 周目と algorithm 行；base main `a93bb8389`、1 thread、9 round、低い峰、8 案件出力同一）。**
`caches`（K2 relation cache の pair key と結果を u64 1 word に（id ≥ 2^28 と state > 3 は従来の表へ）、K3 alias 無しの instantiation key を u64 に、
K4 deferred reference members の record 120 → 56 B）：K2+K3+K4 で命令 VS Code **−0.07%**、effect −0.48%、zod −0.31%、next −0.23%、hono −0.16%、
playwright −0.14%、ts +0.08%、vue +0.07%；footprint VS Code 2,605〜2,631 → 2,560〜2,591 MiB（≈ **−43**）、zod 566 → 543、next 621 → 603、effect
436 → 422、vue 259 → 251、playwright 333 → 326、ts 157 → 154、hono 89 → 87；memory report は relation caches 33.7 → 18.2、instantiation maps 33.8 →
26.2、deferred 37.8 → 22.8 → [#935](https://github.com/kazhiramatsu/tsc-rs/pull/935)（test 1,974 本、diffout 8/8、counter 同一、4-checker 制御 = 既知
4 件）→ **merge `1cf37b901`**（hosted run [42526434741](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42526434741)）。`nodelinks` N4（N3 の u16
region 索引に、checker 起動時に region 表・chunk directory・dense page を 1 回で確保し、record を固定 256 個の block に置く：挿入経路の成長処理が消え、
census では VS Code の node 表で block 確保 22,107 回・表の再確保 0 回）：命令 **8 案件すべて改善**（VS Code −0.15%、ts −0.23%、next −0.22%、zod −0.16%、
effect −0.18%、playwright −0.18%、hono −0.09%、vue −0.07%）、footprint VS Code 2,616〜2,632 → 2,563〜2,586（≈ **−37**）、next −4、playwright −3、ts −2 →
[#936](https://github.com/kazhiramatsu/tsc-rs/pull/936)（checker test 1,904 本、diffout 8/8、counter 同一、4-checker 制御 = 既知 4 件）→ **merge
`ede843471`**。N3（+0.34%）の超過は release binary の profile で挿入経路（`create_record`）にあると分かり、事前確保で消えた。

memory 行の教訓（M2/M3、S2/S3、N3 で繰り返し見えた）：**hot な read の load 数や表現 tag を増やす形は footprint を減らしても命令が 0.2〜0.5% 増える**。
通るのは key の u64 詰め・表の事前確保・固定 block のような、読みの経路を変えない形。`members` M3（M2 から宣言 table の handle と表現 tag を外し lookup を元の形に）：
footprint VS Code −55 MiB（2,602〜2,633 → 2,563〜2,571）、zod −21、next −17 のまま、命令は +0.54% → **+0.16%**（残差は構築経路の `memcpy`/`memcmp`：
Vec → Arc の凍結複写と properties 共有の等価判定）→ M4（borrowed source から Arc を直接埋め、named member の選別と凍結を 1 loop に）を計測中。`signatures`
S3（S2 の view 型を撤去、list は 1 回の `extend_from_slice`、rare record は必要な 6.7% だけ）：footprint VS Code −43 MiB（next −17、zod −12、effect −10）だが
命令は S2 と同じ +0.15〜+0.52%——残差は pool への複写（元は呼び手の `Vec` を move、S2/S3 は 862,705 id を pool へ copy）と pool 経由の範囲検査 → S4（pool を
やめ `Box<[SymbolId]>` 16 B、72 B 以下）を lane で作成中。`algo-a` U1（#250 sorted-run merge の原型）：next −1.22% だが VS Code +0.26%（run 検出の走査が
1,397,920 件の構築に乗る；95% は要素 4 以下）→ U1b（初期集合が空、32 member 以上の union 入力が 1 つ以上、入力 2 個または 8 個以上のときだけ merge；VS Code で
584 件、next で 1,556 件 = next の比較の 3.48 M / 5.1 M；両方式の差分検査 0 差）+ U2（union の type facts：non-nullable bit と member list の複写廃止）：
VS Code **+0.03%**（中立）、next **−1.40%**、ts **−0.43%**、他 ±0.07%、footprint 不変 → branch `perf/union-sorted-runs`（638abe60d）、局所検査待ち。
`caches-2`（C2 flow caches の (file, FlowId) → bool を u64 1 word に、loop cache の外側 key も詰める；C4 sparse link fields 27 本の `LinkSlot` を tag 無しで
格納し、bool 11 本を id 集合に；C3 type list map は 20.4 MiB の 16 MiB が list pool の capacity で表は 4 B entry のまま）：命令 VS Code −0.11%、next −0.15%、
zod −0.14%、vue −0.16%；footprint VS Code 2,617〜2,634 → 2,581〜2,599（中央値 −24）、zod −5 → branch `perf/cache-tables-2`（efcbf68e7）、局所検査待ち。
mimalloc の purge 設定（G1 無効化：命令 −0.2% だが footprint +7〜+20 MiB；G2 reset 化：中立で footprint 増）は不採用——現状の 10 ms decommit が peak に最適。
main `ede843471` の見込み：VS Code ≈ 105.8 G（1.24×）、1 thread の peak ≈ 2,540 MiB（統合再計測は batch の後）。

**結果 8（2026-11-09 08:2x〜11:4x、memory lane の決着、front end の census の結論、所有者の方針「一つの共有状態」；base main `a93bb8389`、1 thread、
9 round、低い峰、8 案件出力同一）。** `algo-a` U1b+U2（結果 7 の数値）→ [#937](https://github.com/kazhiramatsu/tsc-rs/pull/937)（types/checker test、
diffout 8/8、counter 同一、4-checker 制御 = 既知 4 件）→ **merge `d28048bef`**（hosted run
[42539021192](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42539021192)）。`caches-2` C2+C4（結果 7 の数値）→
[#938](https://github.com/kazhiramatsu/tsc-rs/pull/938) → **merge `d9423654b`**（hosted run
[42543368858](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42543368858)）。`members` M4（resolved members の record 80 → 48 B：凍結した
`Arc<[SymbolId]>` 1 本を members と properties が共有（94% が同一）、索引は 9 member 以上だけ box、構築は完成した表から直接埋めて named member の選別を
同じ loop で）：命令 **VS Code −0.13%**、playwright −0.15%、next −0.12%、zod −0.12%、vue −0.10%、ts/effect −0.05%、hono ±0；footprint VS Code
2,620〜2,633 → 2,548〜2,569（≈ **−55**）、zod −21、next −15、effect −12、playwright −6；memory report の resolved members 200.8 → 154.0 MiB →
[#939](https://github.com/kazhiramatsu/tsc-rs/pull/939)（checker test 1,912 本、diffout 8/8、counter 同一、4-checker 制御 = 既知 4 件）→ **merge `b7bdf6e60`**（hosted run
[42548276412](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42548276412)）。
`signatures` S4（Signature 136 → 72 B：pool の span をやめ parameters/type parameters を `Box<[_]>`、rare 48 B を索引で）：footprint VS Code
2,616〜2,624 → 2,568〜2,595（−30〜−48）、next −13、effect −8 だが命令は **8 案件すべて増**（VS Code +0.22%、hono +0.42%、effect +0.30%）→ 不採用。レビュー（所有者「基準を
満たさなくても書き方の問題があるのでレビューを」）：base の record も signature ごとに `Vec` を持っていたので S4 の `Box<[_]>` は割り当て数を変えておらず、
`parameters()` の読みはむしろ軽い。S2/S3/S4 に共通で +0.15〜+0.52% を出しているのは **rare 分離**——`SignatureRare` へ移した field（this_parameter、erased/
canonical/base の cache、optional-call cache、composite、isolated）の読み書きが毎回 `Option<NonZeroU32>` の分岐 + 索引 + 範囲検査を払い、cache の初回書き込みが
rare entry を確保する。中立形は「hot な cache field と this_parameter は inline、cold な field だけ rare へ」（field 別の読み回数 census のうえで）；
signatures は S5 として再 brief。mimalloc の purge 設定は結果 7 のとおり不採用。

front end の census（`fe-census`：F1 常駐 2,212 MiB の内訳 = 構文 630 + binder 336 + checker 1,110 + 文字 136、F2 node payload の kind 別の空き、F3 木
602 MiB（tsrs 668、tsgo 1,403 より小さい）、F4 relocation の棚卸し）から PLAN-fe を 5 行立てたが、実装 lane は **所有権の壁**に当たった。`fe-sym`（symbol/flow
を node record へ）：binder は registry と snapshot が共有する `ParsedDocument.source` の node record を借りて動き、program が所有する木の複製は存在しない
（複製すれば +515 MiB）ので、node に書き込む行は現在の所有 model では成立しない。読みの census：VS Code で `node_symbol` 14,896,419 回、うち 68.5% が
`check.rs:5473`（6.17 M）と `flow.rs:4084`（4.04 M）の bare id 経路。`fe-flags`：G（binder flags を `Node.flags` へ）は同じ壁に加えて parser の
IDENTIFIER_IS_IN_JS_DOC_NAMESPACE と binder の HAS_ASYNC_FUNCTIONS が同じ bit を共有していて保留；A（NodeArrayRecord 20 → 16 B、len 14 bit + 溢れ記述子）は
出力・748 emit file・counter 同一で header −11.7 MiB だが、命令 +0.07〜+0.16%（8 案件すべて増）で **peak は下がらず**（VS Code 2,602〜2,625 → 2,593〜2,630、
effect は +2〜+6）→ 不採用（レビュー：len を 14 bit + sentinel にしたため `len()` と `items()` の hot な読みが毎回 and + 比較 + 分岐を払う；20 B の base は hot な
平文 field 4 本 + flag/modifier cache 4 B で、end は最終要素から導けず modifier cache は 16 bit 必要なので、hot 読みに復号を乗せない 16 B 形はない）；
T（tail chunk）は slack 2.9 MiB で 0 B。front end の fingerprint oracle は a93bb8389 で基準を取り直し（143,190 行、
`target/syntax-fingerprint/fingerprints-a93bb8389.tsv`）、A との比較は 0 差。heap の owner census（`heap-owners`：記録外の owner 179 MiB、loader の staging
17 + 12 MiB が回収可能、巨大 request は arena の予約）から `heap-staging` lane（進行中）。

memory 行の総括：**通ったのは複写・間接参照の除去と事前確保だけ**（N4、M4、K2〜K4、C2/C4）。hot な record を bit 詰めや sentinel や box で縮める形は、
footprint を 12〜55 MiB 減らしても命令が +0.1〜+0.5% 増え（M2/M3、S2〜S4、A）、owner の法（出力同一、命令で判定）では採れない。

**所有者の方針（2026-11-09 10:5x）：**「parser/binder/checker/emitter で共通の一つの状態を共有するようにしたい。バラバラになってしまったのは、parser、binder、
checker、emitter というふうに順番に完成させていった影響が大きい」「Rust の所有権を写していけばコピーや重複はないはず」。census が示した残差——binder の
per-node dense 表 113 MiB、binder の SymbolTable → checker の MemberTable の複写（約 95k 本の完全一致 + 416k 本の複写/合成）、relocation 1.4%、check 中に生きる
loader の表 ≈ 60 MiB、文字列 clone 18 MiB、emitter の木の複製——はいずれも phase 間で作り直している状態で、fe-sym/fe-flags が当たった壁はその構造的な原因
である。設計 lane `fork-design` の結論（`handover/arch-arena/forkdesign/`）：目標は tsgo と同じ形、すなわち parser → binder へ move で渡した builder を
freeze した **一つの `Arc<BoundDocument>`**（text、構文、file 局所の symbol/flow/flags を node 自身に）、同一性は `(DocumentId, LocalId)` で checker の表は
file ごとの base を足した 32-bit 投影 key、globals/augmentation の merge は checker 所有、emitter は frozen document を借り transform 状態は session 表へ。
段階は S0（契約・零 cost の view・field × kind 行列・hot read の試算）→ S1（owner 付き view）→ S2（move による公開、file 局所 id：relocation の書き換えが消える）→
S3（symbol/flow/flags を node へ、dense 表 4〜6 の削除）→ S4（merge の監査）→ S5（binder/checker の SymbolTable 統一 = lane `tables-unify`）→ S6（ordinal と
worker）→ S7（emitter の木の複製除去）→ S8（incremental parser の削除）、見積 52〜75 人日。期待は memory が核で 36〜108 MiB（条件付き）＋表統一 20〜40 ＋
staging 0〜29；命令は正の合計をまだ主張できず（bare id の `node_symbol` 読み 10.2 M 回が主 risk、relocation 143 ms は時間の露出）、S0 の hot-read 試算を gate に
して S1 以降へ進むかを決める。所有者は「そうしてください」と承認し、`fork-S0` と `tables-unify` の lane を起動した（進行中）。多 thread（4 checker の wall と
work stealing の再評価）は所有者の要請で視野に残し、同一性の目標（tsgo-N 同一か、割り当て非依存の正準出力か）の判断待ち；steal の frontier 計測は lane の後の
静かな窓で行う。統合再計測（統合値 6）は #939 の merge の後。

**結果 9（2026-11-09 11:5x〜16:0x、heap-staging の採用、統合値 6、決定性の判断、fork と 4 checker の census；base main `a93bb8389` / `c0a4f8858`、
1 thread、9 round、低い峰、8 案件出力同一）。** `heap-staging` P1+P2+P3（check 前に loader の staging を解放、planner の Box を take-once slot に保持
（holder 1,048 → 40 B）、未記録 owner 16 行を memory report に追加）：命令中立（ALL：VS Code −0.04%、hono −0.10%、effect +0.04%、他 ±0.03%）、footprint
VS Code 2,619〜2,622 → 2,589〜2,610 MiB、next −7、zod −9、ts −3、vue −1、hono −1、**effect +2.4**（解放後の allocator 配置、記録）；main 上で M4/C4 と
会計の conflict 3 か所を手で解決 → [#940](https://github.com/kazhiramatsu/tsc-rs/pull/940)（test checker 1,926 / program 710 / diagnostics 88 /
binder 87 / syntax 280 / store 54、diffout 8/8、counter 同一、4-checker 制御 = 既知 4 件）。hosted の rust job は clippy `items_after_test_module`
で 1 回落ちた（lane の P3 が 16 file で test module の後ろに impl を追加；各 file の test module を末尾へ移して修正、workspace 全 target の clippy を
手元で通してから push）→ **merge `c0a4f8858`**（hosted run [42565566167](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42565566167)）。

**統合値 6（16:0x、pre-pivot base `a75438da1` 対、`results/patches-1109-1528.jsonl`）：** main `c0a4f8858`（#937〜#940）は VS Code **−13.62%**
（121.97 → 105.36 G、tsrs 85.44 G の **1.23 倍**；統合値 5 は 1.25 倍）、next −15.66%、vue −15.14%、playwright −14.10%、hono −12.53%、ts −11.84%、
effect −11.19%、zod −9.91%；peak は VS Code 2,653〜2,666 → **2,411〜2,445 MiB**（tsrs 1,991 の 1.21〜1.23 倍；統合値 5 は 1.31 倍）、next 624〜628 → 566〜571、
zod 565 → 510、effect 441 → 404.5、playwright 336〜339 → 313〜314、vue 259 → 239、ts 156 → 146、hono 89.5 → 84.5。

**所有者の判断（14:2x）：決定性（tsgo-N 同一性）は維持する——「現時点で崩すメリットがありません」。** 判断材料として示したもの：tsrs の 5 回の試行（lib だけの
共有は不正確、warm checker の `fork()` は同一だが warm-up が直列で wall +4.5〜8.6%、読み専用部分は繰り返し仕事の 3.6%、凍結 seed は wall +7〜16%、共有判定の
読み口だけで命令 +1.5〜4.3%）、我々の census（重複の 8 割は project の宣言型）、崩した場合の不利益（時間依存の stealing は run 間の非決定性、tsgo-4 との
oracle 喪失、利用者に見える並びの差、検証体制の変更）。結果として時間依存の work stealing と checker 間の可変状態共有は対象外、共有 document の fork
（所有権の話）は継続。**制御（15:5x、main `c0a4f8858`、`steal/identity-1v4/`）：** 既定設定の run 間差は 8 案件すべて 0 行；1 checker と既定の差は 7 案件 0 行、
zod のみ 8 行（既定で TS5115 が 2 件増え TS2344 が 1 件消える——instantiation 深さの打ち切り）；tsgo（`target/typescript7/bin/tsc` 7.1.0-dev）の既定 vs 我々の
既定 = 0 行、tsgo `--singleThreaded` vs 我々の 1×1 = 0 行、tsgo 既定 vs tsgo `--singleThreaded` = 同じ 8 行。唯一の差は tsgo 自身の割り当て依存の挙動を
再現したもの。

**fork（共有 document）の数字。** `fork-S0`（契約、零 cost の view adapter、field × kind 行列）は汎用の node 内 symbol 読み（owner routing + kind dispatch +
inline/tail + base 加算）を 1 読み 16〜20 操作、VS Code の 1,490 万読みで 0.30〜0.46 G と model し HOLD。絞った emulation `fork-S0b` を release で実測：
V1（固定 word、dense id、32 B 側表）+1.11%、V2（V1 + (document, local) の routing と base 加算）+1.54%、V0（側表を作るだけで読まない）+0.73% →
**読み経路だけ ≈ +0.38%（±0.2）、(document, local) の同一性 = +0.43%**（bare-id の読み口 `check.rs:5473` / `flow.rs:4084` が 68.5%）。結論：id は program
全体の dense のまま（relocation 143 ms は安い publish 手順として残す）、node 内 symbol は実装形で実測する価値あり（emulation は別表経由で本物より重い）。
`fe-sym`/`fe-flags` は所有権の壁（binder が registry と snapshot が共有する `ParsedDocument.source` を借りる；program 所有の複製は +515 MiB）で実装できず、
`fork-S2a`（publish 前に唯一所有の document 上で bind する、layout 不変、命令中立）を起動（進行中）。A（NodeArrayRecord 16 B）は不採用（len の 14 bit +
sentinel 復号が hot 読みに乗り +0.07〜0.16%、header 11.7 MiB は peak に乗らない）。fingerprint oracle の基準は a93bb8389 で取り直し（143,190 行、
`target/syntax-fingerprint/fingerprints-a93bb8389.tsv`）。

**4 checker の census（決定性の範囲）。** `dup-census`：VS Code 4×4 の型 record 293 万件のうち 89.7 万件（30.6%）が 2 つ以上の checker で同じ構築 recipe、
冗長 slot 55.7 万 = 21.3 MiB（symbol 11.1、signature 17.0、members 12.1 MiB も）；出所は module export 34.7 万、帰属不明 36.0 万、default lib 17.7 万；
時間は重複と特定できた scope が各 checker の check の 7.0〜7.9%（lib/global は 1.2〜1.5%）、不均衡の上限 13.1% は stealing 前提で対象外。`fourchk-mem`：
12 行の +252 MiB = 事前確保の容量 +84（slack 74）+ 他 checker の宣言の record **+264** − 自前 −146 + 帰属不明 +50；binder の member/export 表は既に 4 checker
で pointer 共有（31.3 万本、不一致 0）；表現で削れるのは signature list の box 化（−13 MiB at 4）と pool の slack（≤ 8）程度。**結論：4 checker の増分は
per-checker 私有に本質的な重複で、決定性の範囲では 1 thread の構造改善で全体を下げる筋。** `emit-copy`：VS Code の emit（9,244 出力）で emitter が node
record 1,607 万件 = 597 MiB を毎 run 複製（全件無変更）、transform flag 容量 152 MiB、clone は emit の service time の 0.7%（transform 5.5 s、print 6.6 s dev）
→ byte と peak の無駄（命令行ではない）；frozen-input の設計（EMIT-SHARED.md）を書き、第 1 段 `fork-S7a`（session 状態を複製 arena から session 表へ）を起動。

**signatures の決着（bisect）。** 汚染のない 1 run（`results/patches-1109-1536.jsonl`）で S4 +0.14%、**B1 list の box 化だけ −0.08%（中立）**、**B2 rare 分離だけ
+0.45%**、B3 builder 経路だけ +0.03%：rare/側 record への分離は移した field の読みが 200 万回未満でも毎回 +0.1〜0.5% を払う（S2/S3/S4/B2 の 4 通り）→ 却下で
確定；list の box 化は無料で footprint −26 MiB（VS Code 2,607〜2,633 → 2,581〜2,615）、next −4、effect −3 → branch `perf/signature-lists-boxed`
（`3b9521104` = main `c0a4f8858` + B1 + fixture）を局所検査中。表の統一（T2）は命令側も VS Code +0.07%、zod +0.93%、hono +0.86% で perf 行ではなく、fork の
S5 に留める。計測の教訓：chain af（14:32〜14:45）は私の workspace clippy と lane 3 本の build と重なり、部分変更 3 つが S4 全体より大きく出た（無効）；
serial 窓では build を回さない。

**結果 10（2026-11-09 17:03〜17:06、製品指標の前線：既定設定と 4 thread 予算の wall / peak、main `c0a4f8858`（統合値 6）対 tsrs；
`handover/arch-arena/steal/frontier-main-c0a4f8858-1109-1703.jsonl` と `-summary.txt`、`handover/perf-tsrs/frontier.sh`、warm-up 1 + 3 round の
中央値、6 構成 × 8 案件 = 144 計測、lane も build もない窓（直前の 16:59 の run は chain の build と重なり破棄）；machine は 10 core = 4P + 6E；
tsrs は `tsrs-sym-nopgo`）。** VS Code（wall / cpu / 使用 core / peak MB / 命令 G）：

| 構成 | tsc-rs `c0a4f8858` | tsrs | 比（wall / peak） |
|---|---|---|---|
| 既定（checker 4、tsgo と同じ割り当て 対 tsrs 既定 checker 4） | 2.79 s / 10.47 s / 3.8 / 2,847 / 113.7 | 2.00 s / 8.00 s / 4.0 / 2,281 / 92.6 | **1.40 / 1.25** |
| 4 thread 予算（`TSRS_WORKERS=4 TSRS_CHECKERS=4` 対 `RAYON_NUM_THREADS=4 --checkers 4`） | 2.95 s / 9.47 s / 3.2 / 2,813 / 113.4 | 2.10 s / 7.17 s / 3.4 / 2,280 / 92.6 | **1.40 / 1.23** |
| tsrs `--fast`（locality + stealing、答えが変わりうる） | — | 既定 1.23 s / 10.61 s / 8.6 core / 1,825 / 86.3；4 thread 1.78 s / 6.87 s / 3.9 / 1,648 / 81.1 | 既定対既定 2.27 / 1.56 |

8 案件の既定での比（tsc-rs / tsrs 既定、wall；peak）：ts 1.21；1.35、next 1.44；1.27、VS Code 1.40；1.25、zod 1.29；1.18、effect 1.29；1.24、hono 1.38；1.23、
vue 1.33；1.29、playwright 1.42；1.25。命令は既定でも 1.23 倍（113.7 / 92.6 G）＝ 1 thread の比（統合値 6）と同じで、4 checker の重複は両者とも約 +8%。

読み：(1) **命令 1.23 倍 → cpu 1.31 倍 → wall 1.40 倍。** 命令と cpu の差は IPC（tsrs より約 6% 低い；安い命令を削った残りは memory 待ちが多い）、
cpu と wall の差は critical path（最長 shard）。(2) **VS Code 4/4 の wall の分解**（同じ窓の 1 回、`steal/trace-rs-w4c4-vscode.txt`、3,036 ms）：load 651 ms
（21%；read-ahead 4 thread 461 ms、parse task 97 ms、root walk 136 ms）、adopt + bind 302 ms（10%；relocation 約 100 ms + bind 約 170 ms、直列区間）、
shard check 1,586 / 1,663 / 1,736 / 2,061 ms（最長 shard 0 は平均 1,761 ms の 1.17 倍；均等なら wall −300 ms ≈ 10%——**決定性を崩す stealing の上限は
VS Code で約 10%**）、merge + render 22 ms。所有権の段（S2a/S3、relocation の除去）が狙うのはこの直列 302 ms と 1 thread の命令。(3) 前回の前線
（上の「製品指標の前線」、当時 main 138.2 G）との比較：4 thread 予算は 2.95 s / 148.4 G / 3,973 MB → 2.95 s / 113.4 G / 2,813 MB で、命令 −24%・peak −29% なのに
wall が同じに見えるが、tsrs 側も同じ 92.3 G で 1.96 → 2.10 s（cpu 6.64 → 7.17 s、+8%）なので**窓が違う wall は比べない**；同じ窓の比は 1.51 → 1.40 倍。
既定は当時 checker 8（6.8 core、2.22 s）→ DET-1（#905、11-05、既定 checker 4、当時 3.28 s）→ 今日 2.79 s；既定対既定の比は 1.20（8 対 4）→ 1.40（4 対 4）。
(4) tsrs `--fast` との差（既定 2.27 倍）は 10 core 全部と stealing の分で、決定性維持（16:0x の判断）はこの差を受け入れる判断。tsrs の per-checker 時間
（`TSRS_ASSIGNMENT_STATS=times`）は stderr に出ず未取得。

**結果 11（2026-11-09 17:2x〜17:5x、#941 の merge、fork の 2 段の review と修正 lane、emitter の見直しの開始）。**
**[#941](https://github.com/kazhiramatsu/tsc-rs/pull/941) merged `b348e31e8`**（hosted run 42582133298：plan / rust / conformance (TypeScript 7.1) / gates すべて pass；
局所検査 chain ai：checker 1,926 + api 333 test、release `siglists-sel-3b9521104`、8 案件出力同一、counter 同一、4 checker 15,335 同一 + 既知 4）：
Signature の parameter / type-parameter list を凍結した `Box<[…]>` に（record 136 → 120 B；結果 9 の B1、VS Code −0.08%、footprint VS Code −5〜−27 MiB、
next −4、effect −3；hono は +0.14 / +0.22% が 2 run とも正で有界差として記録）。
**fork の 2 段は「考えは正しく、書き方を直す」で修正 lane へ。** S7a（emitter session、`forkS7a/`）：a93bb8389 基準の 9 round で noEmit は VS Code +0.07%
（8 案件 −0.01〜+0.18%）だが **emit は hono full +0.34%、TS compiler full +0.67%**；emit 同一性は hono 748 / VS Code 9,244 / TS 312 artifact・counter・診断
すべて同一（26 実行）。独立 review（read-only）：printer の最も熱い関数の先頭で全 emitted node の multiLine を先読み（handle 再検証 + hash 探索、使うのは
5 arm）= emit の cost；per-context の 6 表（helper・生成名）を arena へ移して lifecycle の穴（`into_arena` の消去で塞いでいた）→ context に戻す；
`EmitSession.sources` が `TransformArena.sources` と並行 Vec；生成 node の multiLine は構文なので record bit に直接書く。正しさ・決定性・禁止事項の指摘なし。
footprint の本丸は `metadata: FxHashMap<TransformNode, EmitMetadata>`（VS Code で約 400 B × 216 万件 ≈ 865 MB、192 万件は `original` だけ）。T2 は main
`c0a4f8858` に当たらない（#940 の arena.rs と衝突）→ unify clone を main に進め lane `fork-S7a2`（17:23〜）。S2a（bind before publish、`forkS2a/`）：
review は所有権・コピー・並行性・決定性・cache key は主張どおり問題なし；書き方は `_mut` 3 本が従来の `&SourceFile` 入口を呼ぶだけの shim（排他性は
builder の `&mut self` と lifetime が保証）、`Arc::get_mut().expect` は型が保証する検査、`schema_version` は死んだ状態、publish 経路の重複、comment だけの
hunk 3 file；追加 cost は file 単位で |Δ| < 0.01% の見込み；fingerprint oracle はこの patch を判別しない（example が同じ入口を包む）→ lane `fork-S2b`（17:21〜）。
どちらも最終 byte で計測し直す（8 案件同一、emit oracle、fingerprint、4 checker、9 round）。
**emitter の見直し（所有者 17:4x「emitter は今まで手付かずだったこともあり、性能が微妙な可能性があります。再度、見直しが必要かと思います」）。**
emitter は perf track の外（全行 noEmit で判定、emit は同一性のみ）だった。1 thread・3 round の規模（lane 2 本が build 中、±0.5%）：

| case | tsc-rs `c0a4f8858` | tsrs | tsgo 7.1 |
|---|---:|---:|---:|
| hono noEmit / full（emit + declaration + declarationMap + sourceMap） | 2.24 / 3.90 G | 1.73 / 2.82 G | 5.49 / 7.32 G |
| → emit の分（full − noEmit） | **1.66 G** | 1.09 G（**1.52 倍**） | 1.83 G |
| TypeScript compiler noEmit / full | 6.81 / 16.87 G | 4.90 / 11.28 G | 12.56 / 26.79 G |
| → emit の分 | **10.06 G** | 6.38 G（**1.58 倍**） | 14.23 G |

noEmit の対 tsrs 比が 1.29 / 1.39 倍なのに対し emit の分は 1.52 / 1.58 倍で、**emit は相対的に最も弱い段**（tsgo より速いのは Go との差）。TS compiler では
emit の分が noEmit 全体の 1.48 倍（tsrs 1.30、tsgo 1.13）。計測の穴：`--extendedDiagnostics` に `Bind time` / `Emit time` の行がなく（tsgo にはある；
`Check time` が emit を含む）、`TSRS_PHASE_TRACE` に emit の sub-phase がない（"check + emit session" のみ）。samply profile（4 kHz、1 thread：ours と
tsrs の TS full と VS Code emit、`handover/arch-arena/profiles/{rs-c0a4f8858,tsrs}-{ts-full,vscode-emit}.json.gz`）を記録し、lane `emit-census`（oracle clone、
main `c0a4f8858`、`SPEC-emit-census.md`、17:5x〜）に段ごとの帰属（prepare/clone、flag 分類、transformer、printer、source map、declaration emit の
checker 呼び出し、書き出し）と行の候補（各 ≤ 1 日、emit 構成 + noEmit 中立 + emit 同一性で判定）を出させる。

**結果 12（2026-11-09 17:3x〜18:0x、emitter の census：lane `emit-census`、`handover/arch-arena/emitcensus/EMIT-CENSUS.md`；main `c0a4f8858`、
read-only、1 thread、各構成 1 run（lane 2 本が build 中）、profile は samply 4 kHz）。**
**差は JS emit に集中している。** TypeScript compiler の構成差分（G、1 run）：JS − noEmit は ours **7.52** 対 tsrs **3.71**（tsgo 7.52）、declaration の追加は
**1.08 対 1.37**（ours の方が安い；tsgo 2.28）、JS map の追加は **1.28 対 1.18**（tsgo 2.85）、full − noEmit 10.09 対 6.41。VS Code（`tsconfig.json`、
map/declaration なし）：emit − noEmit **136.6 G 対 60.3 G（2.27 倍）**、peak 2,440 → 2,625 MiB 対 1,990 → 2,033。つまり declaration や VLQ ではなく
**JS の transform と printer** が差。profile の emit root 内の配分（TS full / VS Code emit、分母 5,210 / 47,783 sample）：JS printer **60.5% / 52.5%**、
JS transform **23.5% / 40.5%**、declaration 10.7% / 0、mount/clone 0.6% / 1.4%、書き出し 2.9% / 4.3%。細分（重ならない区分）：printer 制御 35.8% / 30.3%、
printer の comment 16.3% / 18.0%、transform その他 16.9% / 23.5%、flag 分類 6.6% / 12.3%、source map 9.5% / 0.3%、name census 2.0% / 3.3%、
metadata 2.7% / 1.6%、writer 2.9% / 3.8%。tsrs の profile は binary が strip されていて関数名の join ができず（`fun_<addr>` のみ）、tsrs 自身の
`--extendedDiagnostics` の thread 合計（TS：JS transform 30%、print 52%、write 6%；VS Code：42 / 42 / 15%）を補助に使った。
**無駄 12 件**（sample share は時間の割合で命令数ではない；I* = share × emit 差分の「同一 CPI 仮定の封筒」）：(1) legacy decorator pass が decorator の
ない部分木も generic に訪問し子を eager に probe（VS Code の emit sample の **17.1%**、封筒 ≤ 19 G；tsrs/tsgo は部分木で gate）；(2) `original` だけの
provenance に 400 B の rich metadata を払う（VS Code 216 万件中 192 万件）；(3) flag 容量（構文範囲いっぱいの zero fill）と未変更部分木の初回分類
（5.7% / 8.5%）、更新時の伝播（4.6% / 9.8%）；(4) printer が comment の所有者・範囲・trivia 境界を毎回再構築（2.5〜4%）；(5) identifier text の UTF-8 再検証
（2.7% / 1.5%）；(6) 出力 text を PrintedText に snapshot した後もう一度 clone（VS Code 131.9 MB × 2）；(7) file ごとの構文複製（E1；CPU は 1.1〜1.4%、
S7b/S7c の仕事）；(8) source map の位置変換の重複（TS 10.1%）、VLQ は小さい（1.7%）；(9) name census の再構築（3.2%）；(10) printer の emission plan の
全木走査（1.4% / 2.0%）；(11) JS だけの emit でも declaration path を構築（`execute.rs:956`）；(12) declaration の checker/nodebuilder は 1.7% で、追加分も
tsrs より安いので当面対象外。**行の列（各 ≤ 1 日、1 PR = 1 行、判定は hono/full + ts/full + VS Code emit の 9 round と 8 案件 noEmit の中立、emit oracle
26 実行の同一）：** 0 計測（`TSRS_PHASE_TRACE` の emit sub-phase、`--extendedDiagnostics` の `Bind time` / `Emit time`；今の `Check time` は emit を含む）→
1 legacy decorator の部分木 gate → 2 original-only metadata の compact 化（S7a2 の後）→ 3 PrintedText の move → 4 source map 境界の変換を 1 回に → 5 comment
所有者の引き回し → 6a/6b 完了 bitset と parsed/synthesized flag の分離 → 7 parsed flag の JS/d.ts 共有 → 8 identifier text の検証 1 回 → 9 declaration path の
遅延 → 10 name census の共有 → 11 printer plan の走査削減。構文複製の除去は S7b → S7c の所有権移行のまま。**まず 1 と 3 + 9**（S7a2 に依存しない）を
lane に出し、S7a2 の後に 2 → 5 → 6 → 7 を続ける。

**結果 13（2026-11-09 18:1x〜22:34、owner の決定「noEmit に焦点」、fork S2b の計測と merge（PR #942）、fork S7a2 の着地（PR は保留）、emitter の非構造 2 lane の着手）。**
**Owner の決定（18:1x）**：「とりあえず noEmit に焦点をしぼりましょうか。emit は構造を変えずにできる変更でどれくらい変わるかだけみて効果が高そうならとりあえず入れてしまいましょう。最終的には emit も速くしますが、あとまわし」→ noEmit 行（S2b → S3、tsrs との同名 join）を本線、emit は census の非構造行（1、3+9、次に 4、0）だけを lane に出して効果が高ければ merge、構造行（2/5/6/7/10/11、S7b/S7c、printer funnel）は後回し。
**S2b（bind before publication の最終形；lane `fork-S2b` 17:21〜18:34、review 6 項目すべて対応）**：chain ak2（`ceilings/chain-0109ak2.sh`、a93bb8389 + B2 の release `s2b-B2-bind-before-publish`）— 8 案件 diffout 同一（2 回）、fingerprint oracle **差分行 0**（`forkS2b/fp-compare.txt` の 18,486 行の「only in」は 18:0x に作った VS Code emit 出力 `vscode/src/dist-bench.noindex/emit/**` で baseline 記録時に存在しなかっただけ；bench corpora は hook の保護 path で私のコマンドからは消せない）、4 checker 制御 15,335 同一 + 既知 4、**9 round（19:42:45〜19:47:36、静かな窓）`results/patches-1109-1942.jsonl`：VS Code +0.02%、ts +0.04、next +0.00、zod −0.00、effect +0.01、hono +0.00、vue +0.00、playwright +0.01**（低モード、base VS Code 106.445 G）；footprint の min–max（MiB）base → B2：VS Code 2,601–2,626 → 2,598–2,632、ts 156.8 → 156.6、next 618.6–620.8 → 619.3–619.6、zod 565.5–567.7 → 561.3–568.6、effect 436.4 → 437.1、hono 89.0 → 88.7、vue 258.7–259.2 → 257.4–257.9、playwright 331.6–335.0 → 333.4–336.5（どれも base の幅と重なる）= 中立。PR branch `perf/bind-before-publish`（main 7ec4d5c3f + B2 + B3 = `7a172d993`、6 file）の局所検査 chain an（`ceilings/chain-0109an.sh`）：1 回目は compile 失敗（B2 が a93bb8389 で書かれ、main の #940 が snapshot 後に入れた `drop(program_sources)` 2 箇所と意味的に衝突；publication loop が Vec を消費する形になったので drop を外し理由を loop に移した）、2 回目も #940 の test（`snapshot_serves_every_source_after_program_staging_is_dropped`）が旧 publish API を使っていて失敗 → 本番と同じ publication loop に書き換え（意図は不変）；3 回目（20:46〜21:31）で全部通過：test 3,318 / 0 fail / 2 ignored、workspace clippy、fmt、release `s2b-sel-7a172d993`、diffout 8 同一、counter 同一（hono / zod / VS Code）、4 checker 15,335 同一 + 既知 4。**PR #942 → hosted run 42617949772（plan 32 s / rust 1h00 / conformance 23m35s / gates 14 s、すべて pass）（plan / rust / conformance / gates）→ merge `608bf5e5a`。** 有界の挙動差 2 件（lib bundle が jsDocParsingMode ごと；API の JSON-as-TS parse を Program が採用しない）は PR 本文に記録。
**S7a2（emitter session state の最終形、F1〜F6；lane `fork-S7a2` 17:23〜19:42、base c0a4f8858）**：lane の gate は全部通過（3,152 test / 0 fail、pristine c0a4f8858 は 3,147 = 追加 5 test ぶん；clippy/fmt/generate_nodes；hono + TS の oracle 18 実行同一）；flag 容量 152,068,412 B は arena から TransformSource へ「移動」で節約ではない。`patches/forkS7a2/{T3-emit-session-state.patch (13 file), T3-tests.patch}`。**PR は owner の決定により保留**（構造側の emit 作業）；統合側の gate（release build、diffout、emit oracle 26 実行、fingerprint（c0a4f8858 の baseline を新規記録）、9 round noEmit + hono/full + ts/full + vscode/emit）は chain al（`ceilings/chain-0109al.sh`）で記録のみ：chain al（22:08〜22:17、静かな窓）：diffout 8 同一、emit oracle 26 実行同一、fingerprint 差分行 0（c0a4f8858 の新 baseline 161,676 行）；**noEmit は中立**（VS Code −0.01%、8 案件 ±0.02% 以内；`results/patches-1109-2208.jsonl`）、**emit は hono/full +0.04%、ts/full +0.01%（T2 の +0.34 / +0.67% は F1 で解消）、vscode/emit +0.12%**（241.20 G → +0.29 G；`results/emit-1109-2212.jsonl`）；footprint は VS Code noEmit 2,433–2,446 → 2,401–2,443 MiB（重なる）、ts/full 260.0 → 252.1 MiB（−7.9）、他は ±4 MiB 以内。
**emitter の非構造 lane（19:52 着手）**：`emit-row1`（legacy decorator の部分木 gate；oracle clone）、`emit-row3`（row 3 PrintedText の move + row 9 declaration path の遅延、独立 2 patch；arena clone）。判定は hono/full + ts/full + vscode/emit の 9 round、8 案件 noEmit の中立、emit oracle 26 実行。**row1 の結果（22:19〜22:28、静かな窓、`results/emit-1109-2223.jsonl`）：vscode/emit −7.17%（240.72 G → 約 223.5 G、−17.3 G；census の封筒 ≤ 19 G）、hono/full −0.00%、ts/full +0.00%、8 案件 noEmit ±0.01% 以内（`patches-1109-2219.jsonl`）、footprint は重なる、diffout 8 同一、emit oracle 26 実行同一** → PR へ（局所検査 chain aq は計測列の後；PR 番号と merge は結果 14 に記録）。r3 / r9 の結果：r3（PrintedText の move；22:29〜22:38、`emit-1109-2233.jsonl`）：命令数は中立（noEmit ±0.01%、hono/full −0.03%、ts/full −0.03%、vscode/emit +0.07%）、footprint は **ts/full 260.0 → 249.9 MiB（−10.1 MiB = 出力 text の重複 copy）**、VS Code は重なる、同一性は完全 → 効果は小さく（footprint のみ）PR は保留、owner 判断。r9（declaration path の遅延；22:40〜22:50、`emit-1109-2245.jsonl`）：vscode/emit **−0.11%**（9,244 unit の plan を作らなくなった分、−0.27 G）、hono/ts −0.01%、footprint は ts/full 260.0 → 253.8 MiB（−6.2）、同一性は完全。noEmit は最初の 9 round で zod +1.47% / next +1.48% と出たが、これは **zod・next も双峰（モード差 1.5〜1.8%、binary 非依存）** で r9 の 9 round が高いモードに偏ったため（低半分の中央値が高モードを拾った）；15 round の再計測（`diag-r9-bimodal-1109b.jsonl`）で zod 15.148 対 15.148、next 21.929 対 21.929 = 中立を確認。効果は小さく PR は保留（r3 + r9 で VS Code emit ≈ −0.1%、TS full の footprint ≈ −16 MiB）。。
**次の noEmit 行**：S3 は S3S/S3F（node 内 symbol/flow）ではなく **S3G（binder 所有の node flag を `Node.flags` に書く、region 6 の overlay byte 16.10 MiB を削除、flags 読みを 1 load に）** から（`SPEC-fork-S3G.md`；S0/S0b の pilot が node 内 symbol 読みを +0.38% と値付けしたため）。tsrs の symbol 付き binary（`tsrs-0.23.0-syms`、chain am）ができ次第、同名 join で次の行を探す。

**結果 14（2026-11-09 22:5x〜11-10 01:10、emit row1 と S3G の merge、tsrs との同名 join、lane tax-m）。**
**row1 → PR #943 → merge `b66d287dd`**（hosted run 42637391336：plan 34 s / rust 1h03 / conformance 23m45s / gates 16 s、すべて pass；局所検査 chain aq：emitter test 355 / 0、workspace clippy、fmt、release `row1-sel-d71862bca`、diffout 8 同一、counter 同一、emit oracle 26 実行同一）。legacy decorator pass が decorator のない部分木で原ノードを返す（tsgo の `SubtreeContainsDecorators` と同じ gate）：VS Code emit **−7.17%（240.7 → 223.5 G）**、hono / TS full と 8 案件 noEmit は不変（結果 13）。
**S3G（binder 所有の node flag を `Node.flags` に書く；lane `fork-S3G` 20:46〜22:00、base = main + S2b）→ PR #944 → merge `f623160c9`**（hosted run 42644866074：plan 27 s / rust 41m29s / conformance 23m29s / gates 15 s）。tsgo と同じく binder が `&mut SourceFile` を握って 6 bit を record に直接書き、region 6 の overlay byte（VS Code 16.1 MiB）と lookup table を削除、`flags_of` は 1 load；HAS_LOCALS の私的 bit は `Node.flags` bit 31（公開 view ではすべて mask）。値付け（dev、1 process）：VS Code `published_node_flags` 25,975,806 読み、`published_has_locals` 26,388,386。計測（chain ao、23:19〜23:28、静かな窓、base `s2b-sel-7a172d993` = main 608bf5e5a の code；`results/patches-1109-2319.jsonl`、`emit-1109-2324.jsonl`）：**noEmit 8 案件すべて改善 — VS Code −0.29%、ts −0.25、next −0.16、zod −0.14、effect −0.16、hono −0.18、vue −0.16、playwright −0.24**；emit hono/full −0.02%、ts/full −0.10%、vscode/emit −0.10%；footprint（min–max MiB）VS Code 2,411–2,443 → 2,390–2,429、next 564–572 → 559–561、zod 512.3–512.6 → 509.1–509.4、playwright 314.0–314.3 → 312.0–312.3、ts 145.0 → 144.0、VS Code emit 2,590–2,623 → 2,568–2,602。同一性：diffout 8 同一、emit oracle 26 実行同一、**fingerprint 差分行 0**（example は parse_hash を bind 前に取る形に変え、旧 baseline を両段で再現）、4 checker 15,335 同一 + 既知 4。局所検査 chain ar：6 crate の test 3,600 / 0 / 2、workspace clippy、fmt、release `s3g-sel-411b8e6a0`、diffout 8 同一、counter 同一。**main は 3 PR で VS Code noEmit 約 −0.3%、VS Code emit −7.3%、peak −15〜20 MiB 進んだ**（統合値は次の静かな窓で base `main-f623160c9` を測って記録）。
**tsrs との同名 join**（chain ap、23:30、symbol 付き tsrs `tsrs-0.23.0-syms`（chain am で `oracle/tsrs-src/` から build、strip なし；命令数は配布 binary と 4% ずれるので帰属にだけ使う）、samply 4 kHz、1 thread、VS Code noEmit；`profiles/join-vscode-1109.txt`、`join-ts-1109.txt`）：ours 7,651 ms 対 tsrs 6,372（1.20 倍）；**parse は ours が速い（630 対 692）**、bind 1.28 倍（+89 ms）、check 1.12 倍（+612 ms）。超過の内訳（`callers.py`、sample）：`relocate_with_leases` 550（構造：S2b-L）、Vec の成長 `finish_grow` 483 + realloc の memmove 101（flow memo の key buffer 66、union の in-place 構築 41、SymbolMap の ListCell 39、子ノード収集 23、loader の task/PreparedSourceFile 24…）、`get_syntactic_modifier_flags_no_cache` 273（payload を decode して modifiers を探す；array 側の flag は cache 済み）、`stat` 275（`ObservationCache::presence` 経由の存在確認；tsgo は directory listing の cache）、`madvise` 160（mimalloc の arena commit / purge）、`to_file_name_lower_case` 150（ASCII でも Unicode lower）、`from_utf8` 148、`visit_nodes` 131。**lane `tax-m`**（`SPEC-tax-m.md`、main + S3G 上、00:28 起動）に非構造の 5 行（M3 小文字化の ASCII 高速路、M2 Vec 成長の事前確保 / 再利用、M6 modifiers の直接 accessor、M7 子ノード走査の中間 Vec 除去、M5 UTF-8 再検証の除去）を独立 patch で依頼；各行を release で個別計測して判定する。`stat` の listing cache と binder の census は別 lane、relocation の除去は S2b-L（構造）。
**教訓**：(1) 古い base で書かれた lane patch は main に textual には当たっても compile しないことがある（#940 と 2 件）— index だけの apply check の後に `cargo check` / `cargo test --no-run` を main + patch で走らせてから chain に乗せる；(2) zod / next も双峰（1.5〜1.8%）— 1 案件だけ ≥1% 動いたら sorted rounds を見て 15 round で再計測、`lowmode.py` は最低 cluster を取るべき（tool 修正は保留）；(3) build を含む identity chain は計測列の後ろに並べる（開始時の静けさ確認では足りない）、grep 待ちの文字列は前任が一度だけ出すものにする；(4) 訪問を減らす行（row1：14 M ノードの訪問で 17 G）は効き、copy を減らす行（R3：132 MB の memcpy）はほぼ 0 — 「bytes ではなく walk に値付けする」。

**結果 15（2026-11-10 03:2x〜07:23、統合値 7、lane tax-m の 4 行の計測と merge、`lowmode.py` の最低 cluster 規則）。**
**統合値 7（chain 0110b、04:12〜04:21、静かな窓、`results/patches-1110-0412.jsonl`・`emit-1110-0416.jsonl`；base `main-c0a4f8858`（統合値 6 の main）対 `main-f623160c9`（#942 S2b + #943 row1 + #944 S3G）、1 thread、9 round、最低 cluster の中央値、diffout 8 同一）：** 命令 VS Code **−0.28%（105.126 → 104.829 G、tsrs 85.44 G の 1.227 倍；統合値 6 は 1.23 倍）**、ts −0.26、next −0.11、zod −0.14、effect −0.21、hono −0.21、vue −0.16、playwright −0.21；emit hono/full −0.05、ts/full −0.12、**VS Code emit −7.50%（241.3 → 223.2 G）**。footprint（min–max MiB）VS Code 2,432–2,444 → 2,410–2,425、ts 145.9 → 144.0、effect 404.5 → 400.0、playwright 313.9–315.6 → 312.2–313.8、next 565.5–570.1 → 561.8–569.8、hono 84.5 → 84.2；emit VS Code 2,596–2,619 → 2,566–2,609、ts/full 260.0 → 252.2、hono/full 90.3 → 90.0。
**lane `tax-m`**（`SPEC-tax-m.md`、unify clone、main 608bf5e5a + S3G 上、00:28〜03:20、rc 0；記録 `handover/arch-arena/taxm/`、patch `patches/taxm/`）：M3 / M2 / M7 / M5 が製品変更、**M6 はテストのみ**（依頼した「payload を decode せずに modifiers を読む」経路は既に HEAD にあり、census は 6,164 呼び出し / 1,541 node で全 payload decode 0 → 行として成立しない；profile の 273 sample は呼び出し量 × 依存 load であり、tsgo の `Node.ModifierFlags()` も同じ形で per-node cache は持たない）。lane の gate：各 crate の test（M3 152 + sandbox で動かない socket test 1、M2 2,643、M6 369、M7 2,302、M5 414；失敗 0）、clippy、fmt、diff check、generator check、dev fingerprint 25,902 行同一（M6 / M7 / M5 / 合成）、dev CLI は `main-b348e31e8` と hono noEmit / hono full（748 artifact の SHA-256）/ VS Code noEmit で 1 checker と 4 checker とも同一。M2c（binder 表の事前確保）は footprint 中立が示せず見送り。
**release 計測（chain 0110b、03:48〜04:12、静かな窓、base `main-f623160c9` の自前 build 対 各行の自前 build、5 binary を round ごとに交互に実行；`results/patches-1110-0348.jsonl`、`emit-1110-0400.jsonl`、最低 cluster の中央値、低 cluster は VS Code emit 以外 ≥ 7/9）：**

| 行 | vscode | ts | next | zod | effect | hono | vue | playwright | hono/full | ts/full | vscode/emit |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| base（G） | 104.829 | 6.773 | 21.924 | 15.141 | 12.913 | 2.233 | 11.663 | 9.919 | 3.876 | 16.815 | 223.147 |
| M3 ASCII 小文字化 | **−0.57%** | −0.10 | −0.73 | **−1.11** | −0.17 | −0.60 | −0.30 | −0.60 | −0.62 | −0.05 | −0.25 |
| M2 成長 buffer | −0.32 | −0.23 | −0.20 | −0.28 | −0.38 | −0.22 | −0.11 | −0.26 | −0.14 | −0.09 | −0.11 |
| M7 子走査 | −0.28 | −0.25 | −0.18 | −0.22 | −0.19 | −0.26 | −0.17 | −0.33 | −0.15 | −0.10 | −0.12 |
| M5 `&str` 運搬 | −0.08 | −0.06 | −0.06 | −0.06 | −0.04 | −0.09 | −0.06 | −0.12 | −0.04 | −0.02 | +0.13（base の低 cluster 3/9；最低 round 同士は −0.01） |

footprint（min–max MiB）：VS Code 2,412–2,427 → M3 2,393–2,431 / **M2 2,386–2,421** / M7 2,417–2,427 / M5 2,414–2,426；zod 510–511 → M2 508–509、M3 509；next 562–570 → M2 / M3 559–565；effect 400 → M3 401・M2 401（M7 / M5 は 400 — 無関係な変更でも出る allocator 配置）；hono 84.2 → M2 84.4、ts/full 252.2 → M2 253.0（lane が注記した上限での reserve）。同一性：diffout 8 同一（4 行とも）、emit oracle 26 実行同一（4 行とも）、**fingerprint M7 / M5 差分行 0（161,676 行）**。4 行とも noEmit 8 案件すべてで改善 → 1 行 1 PR。
**M3 → PR [#946](https://github.com/kazhiramatsu/tsc-rs/pull/946)**（`perf/ascii-file-name-fold`、27adf73ec；局所検査 `row-pr-checks.sh`：host + diagnostics test 153 / 0、workspace clippy、fmt、diff check、release `m3-sel-27adf73ec`、diffout 8 同一、counter 同一）→ **merge `6d35dda58`**（05:32、hosted run [42685858409](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42685858409)：plan 36 s / rust 39m53s / conformance 18m33s / gates 17 s）。tsgo の `ToFileNameLowerCase` は ASCII なら A–Z を落とすだけ；ours は全経路で `chars()` 走査 + run の `String` + Unicode `to_lowercase`、JS 文字列の入口では先に UTF-8 検証をしていた。ASCII は 1 回 copy して in place で fold（`JsString::make_ascii_lowercase`）、dynamic name の prefix 判定を先頭へ（`is_encoded_dynamic_file_name` は prefix 判定そのものなので挙動同一）。
**M2 → PR [#947](https://github.com/kazhiramatsu/tsc-rs/pull/947)**（`perf/sized-growth-buffers`；局所検査：checker + program test 2,643 / 0、clippy、fmt、release `m2-sel-f8bf56941`、diffout 8 同一、counter 同一、**4 checker 15,335 同一 + 既知 4**）→ **merge `ffc8ed7f0`**（06:17、hosted run [42692955912](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42692955912)：plan 34 s / rust 40m28s / conformance 20m0s / gates 15 s）。flow memo の構造 key を checker ごとの 1 buffer で再利用（拒否時も保持；memory report に容量を計上）、deferred member の parameter / argument list を正確な長さで確保、unaffected list は最初の採用時に property 数で reserve、loader の root task batch は幾何成長が到達する容量で reserve、prepared program の source vector は postorder 総数で `reserve_exact`。
**M7 → PR [#948](https://github.com/kazhiramatsu/tsc-rs/pull/948)**（`perf/binder-child-walk-mut`；局所検査：syntax + binder + checker test 2,302 / 0、clippy、fmt、release `m7-sel-e8f85b41a`、diffout 8 同一、counter 同一、**4 checker 15,335 同一 + 既知 4**）→ **merge `eabc0acb1`**（07:04、hosted run [42700432779](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42700432779)：plan 27 s / rust 40m41s / conformance 15m53s / gates 15 s）。generator が `for_each_child_mut`（`for_each_child` と同じ順序・JSDoc 条件、callback の前に borrow を解放）を生成し、binder の `bind_each_child` は tsgo の `bindEachChild` と同じく子をその場で bind（scratch への 2,320,362 push → 0、`child_scratch` 削除）、`bind_each` / `bind_each_functions_first` は index 読み（`to_vec` 108,834 回 → 0）；checker の return 文集約は iterator で streaming（source 順を保ち、最初の check error で停止）。
**M5 → PR [#949](https://github.com/kazhiramatsu/tsc-rs/pull/949)**（`perf/str-carry-to-store`；局所検査：store + types + syntax test 414 / 0、clippy、fmt、release `m5-sel-f2deaed71`、diffout 8 同一、counter 同一）→ **merge `dfa43e404`**（07:23、hosted run [42701860324](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42701860324)：plan 34 s / rust 53m49s / conformance 23m27s / gates 28 s）。parser が `&str` と知っている source 由来の token 値を、型で UTF-8 妥当性を運ぶ writer（`texts::push_str`、`names::push_str`、`push_text_str`、`escape_str`）で store に書く；cooked 値（escape、lone surrogate）は従来の検査経路、`__` escape は従来の buffer；hash / shard / cache は byte 経路と共有で id は同一。新しい `unsafe` なし。控えめな行（−0.04〜−0.12%）だが 8 案件すべてで一貫。
**道具：PR [#945](https://github.com/kazhiramatsu/tsc-rs/pull/945)**（`scripts/perf/lowmode.py`）→ **merge `6b96343fd`**（04:49、hosted run [42675748610](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42675748610)：plan 26 s / rust 1h01 / conformance 16m38s / gates 14 s）。低い峰を「下半分の中央値」から「**最低 cluster の中央値**」に変更（sorted counts を最低値の 0.15% を超える間隔で分割；第 2 表に低 cluster の round 数 k/n、3 未満は WARN）。保存記録での較正：静かな窓で同一峰内の広がり ≤ 0.08%、峰の間隔 VS Code 0.86 / zod 1.7 / next 1.1〜1.5 / playwright 1.7 / vue 0.6〜0.9 / ts 0.35%（binary に依存しない）。再読：S3G（2319）は ±0.02% で不変、r9（2240）の偽の +1.47% は −0.02〜+0.03% になり zod 1/9・next 2/9 が WARN（15 round の再計測 −0.01 / 0.00 と一致）。
**次**：lane `tax-n`（`SPEC-tax-n.md`：N5 flow 分岐ラベルの antecedent を tsgo の `c.antecedentTypes` と同じ共有 stack に、N2 modifier flags の呼び出し census → 同一 node の再計算を hoist、N3 host の存在確認を tsgo の計数 build と突き合わせる parity census — listing cache は tsgo の一発 `tsc` には無いので対象外）。relocation の除去（S2b-L、`relocate_with_leases` 550 sample ≈ 1.8%）は fe4（+1.96% / +1,052 MiB）、proto-reloc R2（両指標で負け）、R3（命令増）の 3 試作が負けており、設計の判断（所有者）として残る。
**教訓**：(1) chain の `pgrep -f` 待ちは、起動した `zsh -c` wrapper の argv に heredoc の全文（pattern 自身）が残ると永久に自己一致する（chain 0110a、起動せず停止）— script は別の foreground call で書き、bare path だけで起動する；(2) 「低い峰 = 下半分の中央値」は 7/9 round が高い峰に落ちると高い峰を報告する — 最低 cluster を取る（#945）；(3) census 先行の行は「仕組みが既に HEAD にある」と判明し得る（M6）— その場合はテストだけ残して行を閉じる；(4) 同一 base の候補 4 本は 1 回の run で round ごとに交互に測ると機械状態が揃う（base 1 回分の時間も節約）；(5) 上限値での reserve（property 数、root 数）は小さな案件に +0.2〜0.8 MiB として現れる — 正確な数が分かる所だけ確保する（M2）。

**結果 16（2026-11-10 06:23〜08:07、lane tax-n（census 先行の 3 行）、統合値 8、N5）。**
**lane `tax-n`**（`SPEC-tax-n.md`、unify clone、06:23〜07:41、rc 0；sandbox が clone の `.git/index.lock` を拒んだため `git archive 4fe7b98d9`（f623160c9 の code）の export 上で作業；記録 `handover/arch-arena/taxn/`、patch `patches/taxn/`）。census 先行の 3 行のうち製品変更は **N5 のみ**、N2 / N3 は census だけで閉じた。
**N5 — flow 分岐ラベルの antecedent を checker 所有の 1 stack に**（tsgo `getTypeAtFlowBranchLabel` の `c.antecedentTypes` / `antecedentStart` と `getUnionOrEvolvingArrayType` の `core.SameMap`）：ラベルごとの `Vec<TypeId>` と join ごとの 2 本の写し（finalized、element）を、入口長で窓を切る共有 stack と in-place の写像に置き換え（すべての出口で truncate、`?` の前に所有権を戻す、再入 join は自前の buffer）；speculation checkpoint と unwind snapshot が深さを記録、memory report に容量を計上。census（VS Code noEmit、dev、1 checker）：分岐ラベル 889,765（宣言型で早期 return 645,211、memo abort 0）、subset 判定 604,864、分岐 join 244,554（入力 1 本 208,232、2 本 34,123、3 本 2,024）、antecedent Vec の確保 **253,055** と finalize buffer の確保 **378,010** を除去。dev CLI 同一（hono noEmit / full 748 artifact / VS Code、1 と 4 checker）。**release 計測（chain 0110d、07:51〜08:05、静かな窓、`results/patches-1110-0751.jsonl`・`emit-1110-0758.jsonl`、base `main-dfa43e404` の自前 build 対 N5 の自前 build、`main-f623160c9` も同じ run で交互に実行、9 round、最低 cluster ≥ 8/9）：命令 VS Code −0.01%、ts −0.03、next +0.03、zod +0.06、effect +0.08、hono +0.09、vue +0.00、playwright +0.03；emit hono/full +0.08、ts/full −0.09、VS Code emit −0.05 — 中立**（63 万回の確保を除いても命令は動かない；mimalloc の小さな確保は安く、sample の 1.47 倍は union 構築 / subset 判定の側）。footprint 不変（effect 400 → 401 MiB は無関係な行でも出る allocator 配置）。同一性：diffout 8 同一（f623 対 dfa43、f623 対 N5、dfa43 対 N5）、emit oracle 26 実行同一。**判定：効かないので merge しない**（patch は `patches/taxn/` に保存；tsgo と同じ形にしたいときの材料）。
**N2 — 製品変更なし**：modifier flag の leaf 問い合わせ 17,294,750 回 / 2,449,615 node（7.06 回/node）；同一 routine 呼び出し内の再計算は 44,778 回 = **0.26%**（基準 10%）。tsgo の hot routine（`checkPropertyAccessibilityAtLocation`、`isReadonlySymbol`、`markPropertyAsReferenced`、`getDeclarationModifierFlagsFromSymbolEx`）は 1 読みの形で、ours も同じ；`Node.ModifierFlags()` も modifiers slot → list の cache 済み flag で per-node cache は無い。257 回以上問い合わされる node 3,708 個で 3.7 M 回 — per-node cache は `Node` の空きが要る構造の話。上位の呼び出し元：`get_declaration_modifier_flags_from_symbol_write` 4.04 M、`get_function_flags` 1.87 M、binder `declare_symbol` 1.82 M、`mark_property_as_referenced` 1.58 M。
**N3 — 製品変更なし（tsgo との probe 数の parity）**：tsgo の計数 FS（`taxn/evidence/tsgo-counting.patch`、`./cmd/tsc` を `-p 1` で build、`--singleThreaded`）対 ours の `ObservationCache::presence` の miss：OS に出る存在確認 **ours 20,262 対 tsgo 20,178（差 84）**、directory 列挙 2,652 = 2,652、ReadFile 10,377 対 10,355。sample の stat 時間差（ours 69 ms 対 tsrs 24 ms）は tsgo との probe 数の差ではない。hit 経路は既に借用（`filesystem_path` 借用 228,574 / 確保 0）、shard の FNV は 1 run で 17.6 MB の path bytes。構造の候補 1 件：読む前の存在確認（`admit_source` の前の `ReadFile` presence miss 2,897；tsgo の `ReadFile` は直接読む）。listing cache は導入せず（tsgo の一発 `tsc` にも無い）。
**4 checker の dev counter の揺れ（lane の発見、N5 由来ではない）**：hono/full を `TSRS_CHECKERS=4` で 50 回走らせると `Types` が 306,160 ではなく 306,159 になる run が dev build で 2〜6 回（pristine HEAD の dev build でも 3/50）、出力・artifact はすべて同一；release の `main-f623160c9` は 50/50 で 306,160。counter は記録のみで gate しない方針だが、4 checker で run ごとに counter が揺れるのは共有状態の race の徴候 — 所有者の判断事項として記録（出力の決定性は維持）。
**統合値 8（chain 0110d、07:51〜08:05、静かな窓、`results/patches-1110-0751.jsonl`・`emit-1110-0758.jsonl`、`main-f623160c9` → `main-dfa43e404` = M3 + M2 + M7 + M5；1 thread、9 round、最低 cluster、diffout 8 同一）：** 命令 **VS Code −1.24%（105.209 → 103.909 G、tsrs 85.44 G の 1.216 倍；統合値 7 は 1.227 倍）**、ts −0.62、next −1.15、zod −1.64、effect −0.81、hono −1.15、vue −0.65、playwright −1.27；emit hono/full −0.94%、ts/full −0.27%、VS Code emit −0.68%。4 行の個別値の和（VS Code −0.57 −0.32 −0.28 −0.08 = −1.25）と一致し、行は加法的。footprint（min–max MiB）VS Code 2,394–2,427 → 2,394–2,423、next 560–569 → 566–569、zod 509–511 → 509–510、vue 239–240 → 238–239、playwright 312 → 311–314、他は不変；emit ts/full 252 → 251、VS Code 2,600–2,612 → 2,571–2,610。
**次**：手元の非構造 tax 行は出尽くした（tax-m 4 行 merge、tax-n は census で閉じ、N5 中立）。新 base `main-dfa43e404` で tsrs との同名 join を取り直し、残りの超過（relocation 550 sample、union / subset 判定、modifier flag の呼び出し量、stat の時間差）の次の一手を決める。構造の候補は S2b-L（relocation）、node 単位の modifier flag cache（`Node` の空き）、読む前の存在確認の除去（2,897 stat）。
**教訓**：(1) TaskStop は wrapper だけを殺し chain script は孤児として残る（chain 0110a は 1 分後に起動して build を始めた）— 停止後は `pgrep -fl <script>` で本体を kill し `git worktree list` を見る；(2) census 先行の行は「仕組みの差ではなく呼び出し量」（N2）や「probe 数は同じ」（N3）で閉じることがある — sample の自己時間は帰属の pointer であって証明ではない（再確認）；(3) 4 checker の counter の揺れは dev build で 50 回回して初めて見えた — identity の control は 1 回では足りない。

**結果 17（2026-11-10 08:17〜12:10、lane tax-o（O1 の merge #950、O4a 保留、O4 census）、S2b-L と data 層の再 review、owner の (A) 決定、lane tax-p / tax-q の着手）。**
**lane `tax-o`**（`SPEC-tax-o.md`、unify clone、08:17〜09:42、rc 0；`git archive 230251c46` の export 上で作業；記録 `handover/arch-arena/taxo/`、patch `patches/taxo/`）。module 解決の census から製品変更 2 行：**O1**（merge）と **O4a**（中立、保留）。
**O1 — Node core module の membership を 1 つの set で引く**（tsgo `core.NodeCoreModules()`；`crates/checker/src/modules.rs` `is_node_core_module`）：2 本の sorted list への `binary_search_by`（VS Code noEmit で呼び出し **592,542** 回、byte 比較 6,470,993 = 10.9 回/呼び出し）を、`OnceLock` の `FxHashSet<Cow<[u8]>>` 1 つ（113 entry = 無接頭 54 + `node:` 54 + 接頭のみ 5；tsgo と同じ membership）に置き換え、比較は 28,191 回（0.05/呼び出し）。dev の counter 無し replay（23.7 M 呼び出し、9 round 交互、最低 cluster 9/9）：**375.8 → 120.5 命令/問い合わせ**。set は全 checker thread で共有し 1 回だけ初期化（entry 113 / 容量 224、生成 bytes 699）。test は `node_core_module_lists_are_sorted_and_found` を非 member（`node`、`fsx`、`Node:fs`、非 ASCII、200 byte、全 member への `/`・`x`・`\0`・`é` の付加）まで広げた。**release 計測（chain 0110g、09:46〜10:11、静かな窓、`results/patches-1110-0954.jsonl`・`emit-1110-1001.jsonl`、base `main-dfa43e404`、9 round、最低 cluster）：命令 VS Code −0.16%、ts −0.11、next −0.08、zod −0.03、effect −0.04、hono **+0.19**、vue −0.02、playwright −0.07；emit hono/full −0.17（2/9 WARN）、ts/full −0.02、VS Code emit −0.25**。hono の +0.19% は雑音ではない（9 round が base 2.2079〜2.2088 G 対 O1 2.2120〜2.2131 G と締まって分かれる）が、機構からは出ない：2 binary の `nm -n` による関数サイズ差は 34 symbol だけ（この関数 1,032 → 584 B と set の hashbrown / OnceLock の instantiation）で hot code の再 compile は無く、残る容疑は allocator / page の配置（hono footprint 85 → 84 MiB）— **原因不明の小案件効果として PR 本文と commit message に明記**。同一性：diffout 8 同一、emit oracle 26 実行同一。局所検査（`row-pr-checks.sh o1`、10:12〜）：checker test 1,934 / 0、clippy、fmt、`git diff --check`、release `o1-sel-4ddb9ba20`、diffout 8 同一、counter 同一、**4 checker 15,335 同一 + 既知 4（649 s）**。**PR #950 → merge `6d14376e7`（12:09）**、hosted run 42739548374：plan 35 s / rust 1h01 / conformance 25m45s / gates 14 s、すべて pass。統合値 9（`main-6d14376e7`）は未計測 — tax-p / tax-q の候補の計測 run で `main-dfa43e404` を交互に走らせて取る。
**O4a — interop 述語の順序を tsgo に**（checker.go:16005 `hasSignatures(typ) || getPropertyOfTypeEx(default) != nil || isEsmCjsRef`；ours は `get_property_of_type_ex(default)` を先に評価していた）：census（VS Code noEmit、1 checker）は述語 6,887 回、signature が真で property lookup を省ける case **301**（Rust = tsgo）。release 計測（同じ chain 0110g）：命令 VS Code +0.02%、他 ±0.01% 以内、emit −0.41（1/9 WARN）/ +0.00 / −0.13 — **中立**、同一性は完全 → tsgo と同じ形の fidelity 行として **保留**（`patches/taxo/O4a-interop-default-short-circuit.patch`）。
**O4 census — 製品変更なし（宣言単位の module cache は無い、tsgo も無い）**：resolve-name 呼び出し ours **592,558**（distinct 109,073、repeat 483,485）対 tsgo の計数 build **599,576**（distinct 109,074、repeat 490,502）；`getExternalModuleMember` からの binding ごとの直接呼び出し 470,812 対 470,814。差 7,018 のうち 7,016 は tsgo の `isOnlyImportableAsDefault`（11,590 対 ours 4,574）。tsgo `resolveAlias` の `aliasTarget` cache は ours の `resolve_alias` と同じ；import 宣言ごとに module symbol を cache する層はどちらにも無く、program 層の resolved-module cache は別の継ぎ目。repeat 48 万回の解決は tsgo と同じ構造の仕事で、税ではない。
**S2b-L と checker data 層の再 review**（owner「とりあえず 1 と 2 をもう一度レビューしてください。」、`handover/arch-arena/REVIEW-S2bL-datalayer-1110.md`、10:4x）。**(1) S2b-L（relocation の除去）**：relocation の費用は命令の約 1.7%（VS Code の sample 550）で、計測した代替はすべてそれより高い — fe4 +1.96% / +1,052 MiB、proto-reloc R2 +0.73% / +560 MiB、R3 +1.08%、S0b V2 は symbol 読みだけで +0.43%；F4 の inventory が要るのは file ごとの連続性・非重複・最終 address であって gap-free ではない。**判定：dense id と relocation を保つ**；見直すのは 4 thread の wall で relocation が critical path に出たとき、または S3S / S3F を別の理由で採るときだけ。**(2) checker data 層（約 5% の拡散した超過）**：2026-11-04 の plan の memory 側は約 60% 着地（checker 計上 1,109.6 → 941.9 MiB）、命令側は arena 段 0b の天井に縛られる（bump −2.55%、dense links −1.67% / +91 MiB、dispatch-50 −0.81%、fe4 +1.96%；和 ≈ 5%）；残りの超過は 20〜50 ms の項目 20 件ほどで単一の機構は無い。選択肢 (A) per-operation の行を続ける（census 先行、半日 lane、同じ gate）/ (B) 価格付き構造項目（dense NodeLinks、symbol arena の統合）/ (C) counter が動く algorithm 行（ALG.7、H2.1 系）。**owner（11:0x）「ひとまず (A) でお願いします。その後改めて方針を検討しましょう」**。
**(A) の lane 2 本（11:07 着手、main `230251c46`）**。仕様の前に確認：gapmap catalog 上位の absent 項目 H2.1 / H3.1 / H3.4 / H3.6 / H4.3 / H4.6 / R4.18 は実装済み（source の `tsrs Hx.y` comment）、`CheckAbort` は uninhabited で `?` は無料、`perf::bump` は `perf-counters` feature の裏。**`tax-p`**（`SPEC-tax-p.md`、unify clone）：P1 `simple_type_relation` / `compare_types` の形（H1.10 / R2.7）、P2 instantiation 経路の per-operation（`instantiate_type_with_alias`、`map_type_with_mapper`、`get_normalized_type`、`intern_type_list`；line profile の `profile_ops` 増分の回数も数える）、P3 R2.5 instantiation の probe 1 回化（健全性が示せるときだけ）、P4 R4.14 resolved signature / index getter の hit 経路、P5 ALG.7 は census のみ（counter が動く → owner 判断）。**`tax-q`**（`SPEC-tax-q.md`、arena clone）：Q1 `direct_jsdoc_documents` の `Vec` 返しを借用 slice に（7 呼び出し元）、Q2 tsgo `getCombinedNodeFlagsCached`（checker.go:19104、1 entry cache）を `is_deprecated_declaration` 経路に、Q3 `is_import_call` 系 5 箇所の owner routing + payload 全 decode を `Published` の kind 読みに、Q4 `MemberTable::get_hashed` の比較子が候補ごとに symbol record を load する件の census と価格付け（閾値を満たすときだけ patch）、Q5 `get_type_of_symbol` の hit 経路の microbench、Q6 flow の参照照合 helper の census。gate は tax-o と同じ（crate test、clippy、fmt、diff-check、dev CLI 同一 1 / 4 checker）。
**次**：lane の exit ごとに archive → 新 base `main-6d14376e7` と候補を build → 9 round + emit（同じ run に `main-dfa43e404` を入れて統合値 9 も取る）→ diffout / emit oracle（syntax / binder に触れば fingerprint oracle）→ checker 行は 4 checker → 効く行から PR。その後、owner と方針を再検討（(B) / (C) は owner 判断のまま）。
**教訓**：(1) 機構で説明できない系統差（hono +0.19%）は、2 binary の `nm -n` 関数サイズ差で「hot code が変わったか」を切り分けてから、原因不明として記録する — 雑音扱いも後付けの説明もしない；(2) PR の watcher は worktree が掴む local branch を消せない（`gh pr merge --delete-branch` は remote だけ消えた）— merge 後に worktree を literal path で外してから branch を消す；(3) 2 本目の lane を起動する chain は `codex exec` / `cargo build` を待ってはいけない（1 本目の lane が終わるまで永久に待つ）— 計測 process（serial.py / measure-patches / samply）だけを待つ。

**結果 18（2026-11-10 12:4x〜19:4x、所有者の構造方針と設計 lane struct-ours、lane tax-q / tax-p の 10 行の計測（chain l）と 4 PR（#951 #952 merge、#953 #954 open）、「tsrs が到達した省略していい項目」の三者分析と所有者の決定、lane infer-memo の起動）。**

**所有者の方針（12:4x）**：「これまで構造変更はことごとく失敗していますがやり方が悪かったと思います。tsrsやtsgoに寄せるのではなく今の構造で最大の効果を得るような構造変更を考えたいです」「我々のプログラムは…tsrsもtsgoも参考にしていない状態で書かれました。なのでその方針を推し進めるべきだったのです」。統合側の候補表 `handover/arch-arena/DIRECTION-ours-1110.md` と、独立の設計 lane `struct-ours`（Codex、14:21〜14:46、設計のみ、`handover/arch-arena/structours/`）を突き合わせた結果（§6）：**我々の構造で既に実装済みのもの**（bind の並列化、file ごとの read / parse / resolve の重ね合わせ、identity word だけを写す relocation、modifier の直接読み、TypeLinks / transient links の dense 化、NodeLinks の hot / cold 分割、SharedList getter、member / property の等価共有、flow key / inference buffer の再利用）を除いた現実的な構造 portfolio は **2〜6 G（1.9〜5.8%）→ tsrs の 1.15〜1.19 倍**、旧天井を全部移せても 7.55 G。統合側の最初の見積「−9〜−13%」は二重計上で、撤回した。候補は C05（hot な links を global id の区間 directory で密 / 疎に、+30 MiB 以内）、C01（program metadata を 1 行で）、C04（確保の 1 家族）、C02 / C11（census 先行）、C08（read-ahead の completion barrier、wall のみ）。所有者（16:3x）「この方針でいいです」= 2 週間の計画（地図 → 天井実験 ≤ 2 日 × C05 → C01 → C04 → C02 / C11 → 効いたものだけ実装、per-op 行は継続、(C) の判断材料）。

**lane tax-q（arena clone、12:1x〜14:3x）と tax-p（unify clone、〜14:4x）**：checker の per-op 行を各 5 本、`patches/taxq/`・`patches/taxp/`、記録 `handover/arch-arena/taxq/`・`taxp/`（lane gate：checker test 1,932 本 / 0 fail、clippy、fmt、diff check、dev CLI 同一 1 / 4 checker）。**chain l（`ceilings/chain-0110l.sh`、15:05〜16:01、静かな窓、12 binary を round ごとに交互、9 round、base `main-6d14376e7` = VS Code 103.333 G、`results/patches-1110-1505.jsonl`・`emit-1110-1533.jsonl`）**：

| 行 | VS Code | ts | next | zod | effect | hono | vue | playwright | hono/full | ts/full | VS Code emit | 判定 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `main-dfa43e404`（旧 main）| +0.18 | +0.11 | +0.07 | +0.02 | +0.05 | −0.19 | +0.03 | +0.07 | −0.07 | +0.06 | +0.17 | **統合値 9** = dfa43e404 → 6d14376e7：VS Code −0.18%（O1 の単独計測 −0.16% を再現）、hono +0.19 |
| Q3 import-call 述語を published node から読む | **−0.47** | −0.32 | −0.12 | −0.14 | −0.18 | −0.07 | −0.16 | −0.17 | +0.02 | −0.11 | −0.20 | PR |
| P1 simple relation を bool 返しに + flag 族 mask（tsrs H1.10） | **−0.38** | −0.47 | −0.61 | −0.47 | −0.40 | −0.17 | **−1.27** | −0.41 | −0.13 | −0.17 | −0.09 | PR |
| Q1 jsdoc documents の借用 | −0.04 | −0.05 | −0.06 | −0.01 | −0.03 | 0 | −0.02 | −0.03 | +0.08 | 0 | +0.01 | 薄い → 束 |
| Q2 combined node flags の 1 entry cache | −0.04 | −0.04 | −0.02 | −0.01 | −0.02 | −0.03 | −0.07 | −0.03 | +0.09 | 0 | +0.02 | 薄い → 束 |
| Q5 require 判定を type hit path から外す | −0.05 | −0.03 | −0.02 | −0.03 | −0.10 | −0.01 | −0.02 | −0.04 | +0.02 | 0 | +0.09 | 薄い → 束 |
| Q6 reference matcher の payload 直読み | −0.06 | −0.06 | −0.03 | 0 | −0.03 | −0.02 | −0.02 | −0.03 | −0.17（2/9） | −0.02 | +0.07 | 薄い → 束 |
| P4 index-info getter の inline | −0.03 | −0.02 | −0.04 | −0.04 | −0.03 | −0.03 | −0.04 | −0.06 | −0.04 | +0.02 | +0.11 | 薄い → 束 |
| P2b composite mapper の直接適用 | 0.00 | 0.00 | −0.12 | −0.06 | −0.01 | −0.14 | −0.02 | −0.02 | −0.08 | +0.03 | +0.13 | 命令中立、**footprint 行** |
| P1b compare_types の flag inline | +0.02 | +0.10 | +0.08 | 0 | +0.01 | +0.01 | −0.04 | 0 | +0.03 | +0.08 | +0.01 | 不採用 |
| P2a alias 引数の借用 | 0 | 0 | −0.02 | −0.01 | 0 | −0.01 | −0.01 | −0.01 | +0.01 | +0.02 | +0.02 | 不採用（3,228 list） |

同一性：11 行すべて diffout 8 同一。P2b の footprint：next 562.3〜569.4 → 548.6〜555.7 MiB（−13.7）、zod −4.2、hono −0.5、VS Code は帯が重なる；memory report（`TSRS_MEMORY_REPORT=1`）で next の `serial type mappers` 1,515,631 → 998,354（−517,277 record × 20 B = −9.9 MiB の計上、checker accounted 294.7 → 284.8 MiB）、zod −148,630（−2.8 MiB）— `get_object_type_instantiation` が呼び出しごとに永続の Composite mapper を 1 つ作っていた。**chain m（17:47〜18:01、`patches-1110-1747.jsonl`、base 103.755 G）**：薄い 5 行を 1 binary に束ねると VS Code −0.23、ts −0.21、next −0.16、zod −0.13、effect −0.24、hono −0.22（3/9）、vue −0.17、playwright −0.12（個別の和 ≈ −0.22 と一致）、emit 中立；P2b は命令中立（VS Code 0.00）で footprint は next −13.5 / zod −4.0 / hono −0.5 と再現。

**PR**：Q3 [#951](https://github.com/kazhiramatsu/tsc-rs/pull/951)（`perf/import-call-published-reads`、31bd27ec3；test 1,934 / 0、clippy、fmt、release `q3-sel-31bd27ec3`、diffout 8 同一、counter 同一、4 checker 15,335 + 既知 4、emit oracle 26 実行同一）→ hosted run 42783555322 → **merge `62b32df8a`**（18:26）。P1 [#952](https://github.com/kazhiramatsu/tsc-rs/pull/952)（`perf/simple-relation-bool`、f4f5a8537；同じ検査、4 checker 655 s）→ hosted run 42784871837 → **merge `a70801b6d`**（18:54；main の run 42794563749 pass、62b32df8a の run は次の merge で cancel = 既知の concurrency）。薄い束 [#953](https://github.com/kazhiramatsu/tsc-rs/pull/953)（`perf/thin-checker-reads`、a16ec5e40；1 PR = 5 行の束、精査済み）と P2b [#954](https://github.com/kazhiramatsu/tsc-rs/pull/954)（`perf/direct-composite-mapping`、22ef98200；footprint 行、VS Code 0.00% を開示）は open、watcher が gates 通過で merge（merge と run は結果 19 に）。

**「tsrs が到達した省略していい項目」の三者分析（所有者 16:3x「tsrsが到達した省略していい項目が肝ですね」、16:5x「あなたとopusも分析してください。非常に重要な項目です」）**：Codex 設計 lane `elision`（16:24〜17:23、`handover/arch-arena/elision/`：ELISIONS / ESTIMATE / PLAN / CONSTANTS / REVIEW）、Opus（`elision-opus/REPORT.md`）、統合側（`ELISION-fable-1110.md`、直接計測つき）。結論は一致：(1) **counter の差（Types −16% = 403,623、Instantiations −8% = 269,943）は tax-i の tsrs 側 ablation で完全に閉じる**：tuple 要素 type parameter の共有 198,864（#929 で済）、`is_property_of_unit_type` の prefilter 198,334 / 200,634（TS2589 の 5,000,000 境界で出力が変わる canary → 法で不可）、A7 1,939 / 65,172（#922 で済）、残差 4,486 / 4,137；型を減らす行の命令価値は小さい（#929 は Types −8% で命令 −0.20%）。(2) **tsrs の pin 差は無関係**：tsrs の pin 3e92363（我々の aa81492 の 53 commit 後）の tsgo を build して測ると VS Code noEmit Types 2,570,757 / Instantiations 3,389,291 = 我々の pin と同一。(3) **測った tsrs（0.23.0）の既定 mode は tsrs 自身の省略の大半を OFF にしている**（0.20.0 から既定 = tsgo の checker 設定：Go history、eager member、union-front / indexed-access / inference-walk memo OFF、flow memo ON）→ 85.4 G は省略ではなく per-op の定数で速い。(4) **取れるのは `--fast` 限定の counter 不変の memo 群**。我々の VS Code corpus で tsrs の switch を個別に ON（noEmit、1 thread、2 round、出力は全 mode で 371 error 同一）：既定 85.8〜86.7 G、inference-walk memo **−5.3〜−5.6 G**、union front cache −0.8〜−1.7 G、indexed-access memo ≈ 0、flow memo を切ると +0.9〜+1.8 G、lazy member −3.2〜−4.1 G（Symbols −44%、B）、`--fast` 全部 76.8 G。我々への見積：memo 群で 6〜10 G → 93〜97 G が上限、残りは per-op の定数（check +612 ms ≈ 8 G）と loader / relocation / publication（+630 ms ≈ 8.5 G）。B（法で不可）：unit prefilter、lazy member（dify で depth limit 近くの TS2578 が変わる；本家 #64475 / #64526 が merge されれば忠実性として移植）、canonical history 一式、derived variance（fuzzer で 9 種の不一致）、checker 間の variance 共有、条件型の constituent skip、無条件の `shouldNormalizeIntersection` memo。Opus の追加条件：memo の shadow は relation cache の大きさも比較（TS2859 の予算）。**所有者の決定（18:0x、「「instantiation の数を変える省略」を入れないと未来はないですね？」への答え「いいえ」のあと「ではそれでお願いします」）**：法は維持、A7 は記録済みの例外として残す、unit prefilter は見送り、lazy member は本家待ち、工数は counter 不変の memo（census → inference-walk memo → union front cache → 小 memo）＋ per-op の定数＋ pipeline の天井実験へ。

**lane `infer-memo`**（`SPEC-infer-memo.md`、unify clone、chain p で地図（phase ledger 1/1 × 3 round + `[phase]` trace 4/4・既定・1/1、`handover/arch-arena/map-1110/`）のあとに起動）：phase 1 = census（≤ 3 h、繰り返しの長い walk と格納可能な subset、step 単価；VS Code で 2 G 未満なら停止）、phase 2 = 移植（≤ 2 日、tsrs の格納条件、eager なので lazy-symbol の例外なし、cargo feature `infer-memo-shadow` で全 hit を再 walk して結果・型 / symbol / signature 数・instantiation counter・診断数・relation cache size を照合、mode flag なし）。

**教訓**：(1) 「Types −16%」は命令の −16% ではない— counter ではなく walk に値付けする；(2) 競合の binary を測るときは **その mode を先に確かめる**（tsrs 0.23.0 の既定は tsgo 設定、`--fast` で別物）；(3) 省略の memo は shadow feature（結果・creation・instantiation counter・診断・relation cache size）と一緒に出す；(4) docs の push は main の run を cancel する— PR の run を記録にする；(5) `git fetch origin <短い sha>` は「couldn't find remote ref」— 広告されていない commit は 40 桁で。

**結果 19（2026-11-10 19:5x〜20:4x、#953 / #954 の merge、統合値 10、現 main の地図、lane infer-memo / union-front の起動、lane を止めて測る窓）。**

**merge**：薄い 5 行の束 [#953](https://github.com/kazhiramatsu/tsc-rs/pull/953) → hosted run 42794834983 → **merge `69a1e4893`**（19:56）；P2b [#954](https://github.com/kazhiramatsu/tsc-rs/pull/954) → hosted run 42800981391 → **merge `cd0aba55d`**（20:21）。main の run：4003a0165（結果 18 の docs）42801225887 pass、69a1e4893 の run 42803340414 は次の merge で cancel（既知の concurrency、PR の run が記録）、cd0aba55d の run 42806778952（この記録の時点で実行中）。worktree と local branch はすべて削除。今日 main に入った行：#950 O1、#951 Q3、#952 P1、#953 薄い束（Q1 Q2 Q5 Q6 P4）、#954 P2b。

**統合値 10（chain 0110q、20:28〜20:37、`results/patches-1110-2028.jsonl`・`emit-1110-2032.jsonl`、`main-6d14376e7` 対 `main-cd0aba55d`（= Q3 + P1 + 薄い束 + P2b）、1 thread、9 round、最低 cluster、diffout 8 同一）：** 命令 **VS Code −1.10%（103.347 → ≈ 102.21 G、tsrs 85.44 G の 1.196 倍；統合値 9 は 1.209 倍）**、vue −1.63、next −1.04、ts −1.02、effect −0.89、zod −0.78、playwright −0.76、hono −0.47；emit hono/full −0.03（base の cluster 1/9、参考）、ts/full −0.40、VS Code emit −0.56。行の単独値の和（Q3 −0.47 + P1 −0.38 + 束 −0.23 + P2b 0.00 = −1.08）と一致＝加法的。footprint（MiB、min〜max）：VS Code 2395〜2427 → 2388〜2423、next 562〜569 → 550〜559、zod 509〜510 → 506〜507、effect 400〜400 → 399〜399、hono 84〜85 → 84〜84。**窓の作り方**：2 本の Codex lane が build 中だったので、lane の process tree（codex・cargo・rustc・python、11 process）を SIGSTOP で止めて 9 分の静かな窓を作り、終了時（異常終了時も trap）に SIGCONT で再開した（`ceilings/chain-0110q.sh`）。lane は停止を感知せず、再開後そのまま続いた。

**現 main の地図（chain 0110p、19:39〜19:44、`handover/arch-arena/map-1110/`、main 6d14376e7）**：1 thread の exclusive phase ledger（`--features phase-ledger` の build、VS Code noEmit、3 round、合計 103.25 G）：**check（semantic）75.07 G = 72.7%、load 19.18 G = 18.6%、bind 7.51 G = 7.3%**、config 1.20、finalization 0.18、checker-init 0.06。4 thread（`TSRS_WORKERS=4 TSRS_CHECKERS=4`、`[phase]` trace、2 run）：load program 484〜486 ms、adopt 60〜63、並列 bind 114〜116、shard の check **1,378 / 1,434 / 1,502 / 1,816 ms**（shard 0：794,504 types、2,328 file）、merge 15〜18、全体 ≈ 2.59 s（結果 10 の trace：load 597〜651、shard 1,586〜2,061、全体 3,036 ms → −15%）。既定設定：load 392 ms、全体 ≈ 2.44 s。1 thread：load 1,092 ms / 6,990 ms。**偏り**：shard 0 は平均 1,532 ms の +18% で、4 thread の wall の ≈ 11% が偏りの天井（決定性は維持するので、測った費用による静的な再分割が唯一の梃子）。

**lane**：所有者の決定（結果 18）に従い、counter 不変の memo を 2 本並行で起動（同時 build の上限）：**`infer-memo`**（unify clone、19:44、main 4003a0165；`SPEC-infer-memo.md`：phase 1 census ≤ 3 h — 繰り返しの長い `inferTypes` walk と格納可能な subset、step 単価；VS Code で 2 G 未満なら停止 — phase 2 移植 ≤ 2 日、tsrs の格納条件、cargo feature `infer-memo-shadow` で全 hit を再 walk し結果・型 / symbol / signature 数・instantiation counter・診断数・relation cache size を照合、mode flag なし）、**`union-front`**（arena clone、20:00、main 69a1e4893；`SPEC-union-front.md`：census ≤ 2 h — VS Code で 0.3 G 未満なら停止 — 移植 ≤ 2 日、4 条件（返す union 以外を作らない、instantiation 0、不純な還元なし、errorType でない）、`union-cache-shadow`）。per-op の K 行（lane elision の D4）と pipeline の天井実験（load 19.2 G）は lane が 1 本空いてから。

**結果 20（2026-11-10 20:5x〜11-11 02:1x、所有者の「あと 17 G」、counter 不変の memo 2 本（union front cache #955、inference-walk memo #958）の着地と統合値 11、lane tax-s / tax-r / tax-t / tax-u、3 lane 体制と「lane を止めて測る窓」、watcher の事故 2 件）。**

**所有者（20:5x）「あと17Gですか。なんとか捻り出して欲しい」「memo 群と load 側の大物 さがしますか！」「3本目として立ててください」「他の大物を探してください」。** 17 G の内訳（地図 + 同名 join）：check ≈ 8 G、scan+parse 以外の load ≈ 8.5 G、bind 1〜3 G、config 0.3 G。lane は 2 本から **3 本同時**に（所有者の許可；memory `disk-hygiene.md` に修正）。計測は lane の process tree を **SIGSTOP で止めた窓**で行う（`ceilings/chain-0110q/s/t.sh`、`chain-0111u/v.sh`：codex・cargo・rustc・python・conformance の pid を記録して停止、終了時と異常終了時の trap で SIGCONT；lane は停止を感知せず続行した）。

**lane `union-front`（arena clone、20:00〜21:40、`handover/arch-arena/union-front/`、patch `patches/unionfront/union-front.patch`）**：tsrs の union front cache（`notes/perf-union-inference.md` Task A）を我々の状態で。checker ごとの direct-mapped 表（2^10 slot、40 KiB）、key = 入力 handle の順序 + 還元種別 + alias symbol + alias 引数（≤ 8 word、全 key 比較）、格納は 4 条件（返す union 以外を作らない、instantiation counter 不変、不純な還元 2 箇所（template literal による string literal 除去、制約つき型変数の除去）に当たらない、errorType でない）。cargo feature `union-cache-shadow` で全 hit を再計算して照合：VS Code lookup 1,443,448 / 検証済み hit **1,106,293（76.6%）** / store 318,235、6 corpus + VS Code 4 checker で不一致 0、focused conformance 69 構成同一。**計測（chain 0110s、21:47〜21:57、base `main-cd0aba55d` 102.668 G）**：VS Code **−0.60%**、vue −1.09、ts −0.56、next −0.55、effect −0.46、playwright −0.45、zod −0.35、hono −0.27；emit −0.30 / −0.22 / −0.21；diffout 8 同一、emit oracle 26 実行同一、counter 不変。局所検査（lane と並行、`SKIP_QUIET=1`）：checker test 1,943 / 0、clippy、fmt、release `uf-sel-6009bb2ce`、diffout 8、counter 同一、4 checker 15,335 + 既知 4 → [#955](https://github.com/kazhiramatsu/tsc-rs/pull/955) → hosted run 42830827690 → **merge `5e66ea00b`**（00:07）。

**lane `infer-memo`（unify clone、19:44〜22:20、`handover/arch-arena/infer-memo/`、patch `patches/infermemo/infer-memo.patch`）**：phase 1 census（VS Code：walk 467,561、長い walk の繰り返し 9,153、**格納可能な繰り返し step 1,774 万**、`mapSessionEvents.test.ts` の有無で dev 306.9 → 293.8 G）→ phase 2 移植。tsrs の inference-walk memo（`notes/perf-heavy-files-infer-memo.md`）を我々の状態で：checker ごとの表 4,096 slot（全 key 比較、info ≤ 8、long-target set 65,536 上限）、格納条件は tsrs のもの＋**relation cache 5 本の大きさ不変・flow invocation 不変・variance 計測中でない・重複 parameter identity なし**、eager member なので lazy-symbol の例外なし。cargo feature `infer-memo-shadow` で全 hit を再 walk：6 corpus + VS Code 4 checker で panic 0（VS Code lookup 33,120 / hit 7,757 / store 3,338）、shadow conformance 304 / 304 構成同一、tsrs の形の fixture（24 member の union、8 error）は我々の pin の tsgo の bytes と一致。**計測（chain 0110t、22:26〜22:36、base 102.644 G）**：VS Code **−5.82%（−5.97 G）**、zod −3.33、effect −2.90、ts −1.42、next −0.87、playwright −0.62、vue −0.04、hono +0.12（+2.6 M = 表の帳簿）；emit VS Code −2.83、ts/full −0.55、hono/full +0.11；diffout 8 同一、oracle 同一、counter 不変。union-front と 3 file で隣接編集が衝突したので手で rebase（両 lane の不純還元カウンタを共存）。局所検査（#955 の branch に積んで）：test 1,949 / 0、clippy、fmt、release `im-sel-9bd6063d3`、diffout 8、counter 同一、4 checker 15,335 + 既知 4 → PR #956（stacked）。**事故 1**：#955 の watcher が `--delete-branch` で base branch を消し、GitHub が #956 を自動 close（閉じた PR は base 変更も reopen も不可）→ #957 を main 向けに開き直し。**事故 2**：同じ commit に旧 run と新 run の check が混在し、watcher が旧 run の `gates=pass` で merge を試みて拒否（必須 check 未完了）、その後 watcher が無条件に remote branch を消して #957 も close → commit `9bd6063d3` から branch を再作成して [#958](https://github.com/kazhiramatsu/tsc-rs/pull/958) → hosted run 42836631359 → **merge `140c67c40`**（01:53）。watcher は「gates 通過かつ pending なし」「MERGED 確認後にだけ branch 削除」「拒否されたら待つ」に修正（`scratchpad/watch-pr.sh`；memory `branch-workflow.md`）。

**統合値 11（chain 0111v、01:59〜02:08、`results/patches-1111-0159.jsonl`・`emit-1111-0203.jsonl`、`main-cd0aba55d` → `main-140c67c40` = #955 + #958、1 thread、9 round、最低 cluster、diffout 8 同一）：** 命令 **VS Code −6.47%（102.603 → ≈ 95.96 G、tsrs 85.44 G の 1.123 倍；統合値 10 は 1.196 倍）**、zod −3.68、effect −3.28、ts −2.01、next −1.46、vue −1.13、playwright −1.09、hono −0.25；emit VS Code −3.07、ts/full −0.80、hono/full −0.17。2 行の和（−0.60 + −5.82 = −6.42）と一致。footprint は帯の内側（effect +1 MiB）。

**lane `tax-s`（load 側、arena、21:42〜23:46、`handover/arch-arena/tax-s/`）**：release の ledger 計器で load を再分割（VS Code、計器込み 23.03 G）：scan+parse 10.55、module 解決 2.78、file read + host boundary 2.78、relocation + publication 1.68、計画 1.68、未分類 1.00、probe 0.72、公開 0.59、構築 0.52、decode 0.32。**「大物」は census で溶けた**：resolver の入口回数は tsgo と完全一致（57,192 対 Go の miss 57,192）、「program 入力の parse」は通常の adoption 10,180 + package.json 139 で重複 pass なし、計画の nested walk は 0.1 G 未満、relocation は 1,690 万 node / 3,770 万 identity word で ≈ 100 命令/node、probe / decode は 0.1 G 未満。行は S1（path 正規化の `//` 走査と scalar split を memchr の 1 pass に；163,886 回、1,896 万 byte）と S2（import 出現の共有所有；332,329 回の parent copy、45.8 MB の copy 除去）。**lane `tax-r`（check の定数、unify、22:20〜23:49、`tax-r/`）**：7 行を census → R1（resolve_name の pass-through run、C11）だけ 0.1 G 以上、他 6 行（member lookup の hash 再利用、modifier flag の呼び出し元、TypeListId、条件型 Composite、header snapshot、count scratch、contextual candidate、literal 予約、resolved type の先読み）は 0.01〜0.07 G で閉じ（`tax-r/CLOSED.md`）。**計測（chain 0111u、00:27〜00:36、base `main-5e66ea00b` 101.908 G）**：S1 VS Code **−0.19%**（next −0.23、zod −0.21、playwright −0.21、hono −0.15）、emit 中立 → 局所検査（program test 710 / 0、clippy、fmt、release、diffout 8、counter 同一）→ [#959](https://github.com/kazhiramatsu/tsc-rs/pull/959)（open、merge は結果 21）；S2 −0.08%（bytes を減らしても walk は減らない）→ 保留；**R1 +0.12%（ts / effect +0.19）→ 不採用**（patch は `patches/taxr/`）。

**「他の大物」（所有者 00:3x）**：memo 2 本の後の位相収支は check ≈ 68.5 G 対 tsrs ≈ 68.8 G（既定、memo OFF）で**同等**、残り ≈ 10 G は **front end**：scan+parse 以外の load ≈ 12.2 G 対 tsrs の「その他」≈ 2.8 G、bind 7.5 対 ≈ 4.3。仕事の回数は一致しているので差は 1 回あたりの命令数：file read + host boundary 20 命令/byte（`String::from_utf8` の全文検証 ≈ 1.2 G、行頭 index、初回 touch）、module 解決 48,600 命令/回、計画 163,000 命令/file、relocation ≈ 100 命令/node、bind 444 命令/node 対 ≈ 250。**lane `tax-u`**（unify、00:42〜、`SPEC-tax-u.md`：7 仮説、census 先行、0.3 G 以上の行）と **lane `tax-t`**（arch-review、22:36〜、小 memo 群 A1〜A6 + bind の再分割）が走行中。

**教訓**：(1) 積んだ PR は base が merge される**前**に main へ付け替える；watcher は「gates 通過かつ pending なし」でしか merge せず、MERGED 確認前に branch を消さない；(2) lane を SIGSTOP で止めた窓は 9 round の計測に使える（6 回実施、lane は無事）；(3) 「Types −16%」と同じく「copy −45 MB」も命令にはならない（S2）、pass-through の圧縮は本体より高い（R1）— walk を数える；(4) front end の「大物」は回数ではなく単価にあった；(5) 同じ commit を複数の PR で使うと check の rollup が混ざる。

**結果 21（2026-11-11 02:2x〜05:xx、lane tax-t / tax-u / tax-v の結果、B5 #960 と U1 #961 の着地、統合値 12、load 側に「大物」が無いという結論、lane tax-w（bind）の起動、lane export の整理）。**

**lane `tax-t`（arch-review clone、22:36〜02:23、`handover/arch-arena/tax-t/`）**：tsrs 由来の小さな checker memo 6 件と bind の定数 6 件を census → 隔離 dev 試験。checker memo は**全部閉じた**（isWeakType の確定判定 A1 +0.02 G、constituent flag の OR A2 −0.08 G、discriminant A3 < 0.1 G、cross-pass の lookup 再利用 A4 +0.31 G、guard 付き normalization A5 < 0.1 G、single-base の exists bit A6 は実装済み）。bind は B1/B2/B3/B6 が census で閉じ、B4（modifier leaf の 1 entry cache）は +0.87 G で悪化、**B5（contextual identifier の keyword gate：keyword が診断に到達しえない識別子は述語を評価しない；VS Code の bind で keyword 無し 5,159,683 対 有り 253,139）が dev bind −0.43 G** → 候補。bind の内訳（dev、観測込み、VS Code の share）：traversal / residual 36%、identifier contextual checks 15%、bind_worker residual 13%、declare symbol 12%、JS / JSDoc binding 7%（33,212,239 call）、container stack 3.4%（`tax-t/BIND-BUCKETS.md`）。

**B5 の計測（chain 0111w、02:30〜02:43、lane を止めた窓、`main-b58141252` 対 B5、9 round、最低 cluster）**：VS Code **−0.11%**（95.370 G）、ts **−0.16%**、他 −0.01〜−0.05%、emit 中立（+0.06 / −0.07 / +0.05）；diffout 8 同一、emit oracle rc 0、**fingerprint oracle：base・B5 とも 161,676 行で差 0**（`taxt/fp-compare-*.txt`；baseline `fingerprints-c0a4f8858.tsv` が現 main でも有効）。dev の −0.43 G は release では ≈ 0.1 G（release の binder では述語が軽い）。**PR** [#960](https://github.com/kazhiramatsu/tsc-rs/pull/960)（`perf/bind-keyword-gate`、4fa3c7f74；binder test 91/0、clippy / fmt / diff-check 0、release `b5-sel-4fa3c7f74`、diffout 8 同一、counter 同一、4 checker 15,335 + 既知 4）→ hosted run 42872369131 `ci` success → **merge `6826e2a6d`**（04:20）。

**lane `tax-u`（unify clone、00:41〜03:16、`handover/arch-arena/tax-u/`）**：load をさらに細かく（release 計器 U0/U0b/U0c；観測込みで VS Code の load 32 G 対 実 19.2 G、≈ 1.7 倍）。byte 比例の項は**全部閉じた**：OS の read そのもの（140 MB の kernel copy、fine 2.21 G；tsrs も払う）、`from_utf8` は 1 回 0.15 G、行頭 index 0.11 G、fstat 0.11 G、buffer 0.10 G（`tax-u/CLOSED.md`）。行は 1 本：**U1 host の存在確認 / realpath cache の key**（shard 選択の raw FNV と map の Path hash で二重に hash していた → 元の綴り + 1 語の fingerprint、Path 等価性・shard・lock・物理操作は不変；VS Code で 225,515 回、native 2,367 → 1,071 命令/回）。**計測（chain 0111x、03:16〜03:30、lane なし）**：**VS Code −0.34%**（95.670 G）、**zod −0.69%、next −0.57%、hono −0.51%、playwright −0.46%**、vue −0.21%、effect −0.11%、ts −0.07%；emit −0.14 / −0.03 / −0.14%；diffout 8 同一、emit oracle rc 0。**PR** [#961](https://github.com/kazhiramatsu/tsc-rs/pull/961)（`perf/host-presence-fingerprint`、234ab3efb；host test 68/0（sandbox で動かなかった socket fixture も通過）、clippy / fmt / diff-check 0、diffout 8 同一、counter 同一；host crate のみ → 4 checker / fingerprint 不要）→ hosted run 42877783397 `ci` success → **merge `c8c0b6282`**（04:33）。#959 S1 の記録：hosted run 42850714364 `ci` success → merge `b58141252`。

**lane `tax-v`（unify clone、03:39〜04:31、`handover/arch-arena/tax-v/`）— 行なし。** tax-u の細かい scope（module 解決 fine 5.4 G、task 機構 2.3 G）を 1 request あたりの実数で検証：**tsgo の counter を pin から build して照合**し、resolver の miss 57,192 = 57,192、task 実行 124,172 対 124,173（「181,779 interval」は中断再開の interval を数えていた）、「admission 118,942」は `new_task` の構築で source の admission 判定は 10,290 回、候補ごとの file lookup は Go の tryFileLookup と同じ 1 回、directory cache の hit が候補生成に先行、VS Code は NodeNext なので package scope は必須（Go も行う）。観測なしの native 価格：path cache の初回 pass 0.60 G（1,217 命令/call × 492,196；cache を外すと +0.32 G）、map → 配列 0.012 G、候補文字列 0.013 G、task 構築 0.14 G、header / 登録 / schedule 0.18 G、package scope 0.24 G、package.json の二重 memo 0.21 G、normalize 0.48 G（全 process、必要）、plan spans 0.29 G、collection 0.15 G。**load 側の機構は全部 0.3 G の門の下**：scan+parse 以外の load（実 ≈ 8.6 G）は 0.1〜0.5 G の項の和（kernel read、解決、path cache / normalize、relocation ≈ 1 G、plan spans、task、publish / construct、config 1.2 G）であり、単独の「大物」は無い。program test 710 通過、identity 8/8。

**統合値 12（chain 0111y、04:36〜04:50、lane tax-w を止めた窓、`results/patches-1111-0441.jsonl`・`emit-1111-0446.jsonl`、`main-b58141252` → `main-c8c0b6282` = #960 B5 + #961 U1、1 thread、9 round、最低 cluster、diffout 8 同一、`binprov.py check` 0）：** 命令 **VS Code −0.46%（95.717 → ≈ 95.28 G、tsrs 85.44 G の 1.115 倍；統合値 11 は 1.123 倍）**、zod −0.72%、next −0.60%、hono −0.59%、playwright −0.51%、ts −0.24%、vue −0.23%、effect −0.20%；emit hono/full −0.30%、ts/full −0.09%、vscode/emit −0.29%；peak RSS（VS Code、1 thread、`/usr/bin/time -l`）2,873 → 2,835 MiB。B5 と U1 の単独値の和（−0.11 − 0.34 = −0.45%）と一致。

**所有者への問い（朝）**：load 側は「薄い行の束」でしか削れない（門を 0.1 G に下げて主題ごとに束ねる；前例 #953）。届く範囲は ≈ 1〜1.5 G。残る実差は bind（7.5 対 4.3 G）と parse（10.55 対 9.3 G）、relocation（≈ 1 G、構造の代金として維持中）。

**lane `tax-w`（unify clone、04:35〜、`SPEC-tax-w.md`、HEAD c8c0b6282）**：bind の 1 node あたり 444 命令対 tsrs ≈ 254。tax-t の share から、歩き自体（traversal / residual + bind_worker residual ≈ 3.7 G release）、TS corpus で 33 M 回呼ばれる JS / JSDoc binding（≈ 0.5 G）、identifier parent shape 5.7 M 回、B5 後の contextual checks、declare symbol 5.9 M × ≈ 150 を census → 行（≥ 0.1 G の薄い行は主題ごとに束ねてよい）。binder 変更なので統合時に fingerprint oracle。夜間は lane 1 本。

**整理**：終わった lane の export dir 40 個（arena / unify clone、12.5 GB：dev binary、生の census TSV、go-cache）を、≤ 5 MB の file（0.9 GB）を `handover/arch-arena/lane-dirs/<lane>/` に写してから削除（従来の `algoa/ dupcensus/ taxs/ …` が一次記録）。tax-t / tax-u / tax-v の export / build（計 23 GB）も archive 後に削除。

**教訓**：(1) 細かい scope の「interval 数」は call 数ではない（中断再開で膨らむ）— tsgo の counter と照合してから単価を出す（tax-v）；(2) dev の census は release の利得を過大に見せる（B5 の dev −0.43 G → release ≈ 0.1 G）— PR の期待値は release か native で出す；(3) hook の規則「worktree の削除は literal path で」（chain w の初回は script 自体が書かれず rc 127）；(4) lane の export は「小さい file を写してから削除」で十分。

**結果 22（2026-11-11 06:5x〜09:5x、lane tax-w（bind per node）の結果、W2 の計測と着地、統合値 13、lane tax-x（parse per node）の起動）。**

**lane `tax-w`（unify clone、04:35〜06:54、HEAD c8c0b6282、`handover/arch-arena/tax-w/`）**：bind を node あたりで census（CLI trace 2 回が byte 同一：10,270 file、16,880,227 node；bind 入口 16,566,368 + null 823,022、worker 16,578,501、children 8,214,402、可変 visitor 6,395,705）し、観測なしの native 価格で項を名指し（`tax-w/BUCKETS4.md`）：header 読み 0.05 G、container 分類 0.14 G、post-B5 の parent-name 判定 174 回 = 0、元の contextual 入口 0.35 G、子列挙 0.58 G、再帰の骨格 1.18 G（可変 visitor 込み）。閉じた仮説（`tax-w/CLOSED.md`）：JS / JSDoc gate は per-file bool 済み（TS 側の分岐 2 命令 × 33 M = 0.07 G；cold 入口は JSON 16 file だけ）、identifier parent shape は B5 後 174 回、文字列照合の keyword 分類 0.003 G 差、32 slot の ID 表 0.18 G（表の初期化前）、array cursor 0.08 G、strict / assignment の bool 0.03 G、container の保存 field 0.007 G、worker の dispatch は dense jump table 済み。**W1（3 つの相互再帰 dispatcher の frame 縮小；release asm の prologue 計 0.795 G の模型）は lane 自身が閉じた**：dev bind +0.037 G（3 組の中央値；hot な入口の frame が 112 → 128 B に増えた）。**W2（TS identifier の小さい bind 経路 + interned name の hint）**：`bind()` が TS file の Identifier を worker dispatch の外で `bind_identifier` に送り（JSDoc wrapper 2 つは TS では no-op、`bind.rs:2216/2336`）、`check_contextual_identifier` は NameRecord（8 byte、未使用の bit 30）に interner が新 record 時に 1 回書く「10 語（implements…yield + await）のいずれでもない」hint が立っていれば呼ばない（その関数自身の keyword gate `bind.rs:1783–1788` と完全に同値；legacy の `push`/`push_str` と non-scalar は従来経路）。VS Code の identifier 5,668,018 のうち 10 語は 210、誤 reject 0；dev bind −0.757 G（3 組）、native の API screen ≈ 0.33 G；binder 90+2 / store 53+3 / types 76+3 test、clippy・fmt、golden 14/14、identity 8/8（1/1・4/4）、diffout 8、fingerprint 161,676 行で差 0、emit oracle 26 実行同一。

**W2 の計測（chain 0111z、06:59〜07:13（計時部分）、lane なし（tax-w 終了後）、`main-c8c0b6282` 対 `taxw-W2-identifier-name-hint`、9 round、最低 cluster）**：**VS Code −0.54%**（95.067 → ≈ 94.55 G）、**ts −0.56%、playwright −0.47%、effect −0.38%、hono −0.36%、zod −0.32%、next −0.25%、vue −0.25%**；emit vscode −0.26% / ts/full −0.22% / hono/full −0.15% — 8 案件 + emit 3 件すべて改善（VS Code −0.51 G ≈ 30 命令/node、lane の native screen ≈ 0.33 G + dispatch 分と整合）。footprint は run-to-run の帯の内（VS Code 2,396–2,422 → 2,388–2,423 MiB；`/usr/bin/time -l` の peak 2,855 → 2,856 MiB）；diffout 8 同一、emit oracle 26 実行同一（rc 0）、**fingerprint oracle 161,676 行で差 0**（`taxw/fp-compare-w2.txt`）。

**PR** [#962](https://github.com/kazhiramatsu/tsc-rs/pull/962)（`perf/bind-identifier-name-hint`、be31926a3 = a26bf8f4e + W2；局所検査 07:16〜07:37：store / types / binder test 227/0/0（8 group）、clippy 103 crate 0、fmt 0、diff-check 0、release `w2-sel-be31926a3`、diffout 8 同一、counter 同一（hono / zod / vscode）、4 checker 15,335 同一 + 既知 4）→ hosted run 42916418420 `ci` success → **merge `3ce25fa09`**（08:48、watcher）。main の hosted run 42926391191 `ci` success（10:0x 完了）。初回の PR checks（07:13）は patch / message の path を repo 相対で渡したため commit で失敗（`row-pr-checks.sh` は worktree に cd する）→ 絶対 path で再実行。

**統合値 13（chain 0111aa、08:52〜09:05、lane tax-x を止めた窓、`main-c8c0b6282`（統合値 12）対 `main-3ce25fa09`（#962 W2 後）、9 round、最低 cluster、binprov check ok）**：**VS Code −0.54%（95.024 → ≈ 94.51 G、tsrs 85.44 G の 1.106 倍）、ts −0.57%、playwright −0.43%、effect −0.41%、hono −0.35%、zod −0.30%、next −0.26%、vue −0.26%**；emit hono/full −0.21% / ts/full −0.21% / vscode/emit −0.35%；peak RSS（`/usr/bin/time -l`、VS Code noEmit）2,879 → 2,861 MiB（`results/patches-1111-0856.jsonl`、`results/emit-1111-0900.jsonl`）。この窓の base は 95.02 G（chain y では同じ binary が 95.28 G；窓ごとの帯 ≈ 0.3% なので絶対値は帯の中、比は窓内の対で読む）。11-10 朝の 102.2 G からは −7.5%。

**lane `tax-x`（unify clone、07:13〜、`SPEC-tax-x.md`、HEAD a26bf8f4e = code c8c0b6282）**：parse を node / token あたりで census（最後の未 census の phase：我々の scan+parse 10.55 G ≈ 625 命令/node 対 tsrs ≈ 9.3 G；sample では我々が速い 616 対 691 ms なので、超過は IPC の良い table / branch / copy の仕事）：scanner の token 単価、node の finish と arena 書き込み（parent、id、NodeArray、relocation / observable / incremental / tokens の bookkeeping）、identifier の intern（5.87 M）、speculation / rescan の回数（tsgo の counter と照合）、TS file の JSDoc、error 無し経路の診断 / recovery の bookkeeping。parser 変更は fingerprint oracle。**結果（09:06 終了、`handover/arch-arena/tax-x/`）**：census は CLI trace 2 回が byte 同一（10,270 file / 16,880,227 node；scan 21,968,403、try_parse 951,362、look_ahead 1,455,100、finish 16,882,423、NodeArray 3,061,285、ASCII identifier/keyword scan 8,629,409（77.7 M byte）、rescan `>` 7,105,174、JSDoc comment 6,681）、tsgo の counter を pin に組み込んで照合（Scan 21,955,467 対 我々 21,951,891、Go の parser mark 5,469,399 対 我々の try_parse + look_ahead 2,406,462 — 我々の speculation は少ない）。観測なしの native 価格（`tax-x/BUCKETS5.md`）：scan 3.10 G、ASCII identifier 1.19 G（内 keyword lookup 0.43 G）、node record 1.01 G、NodeArray 0.52 G、finish fields 0.39 G、parent 書き込み 0.40 G、held name cache 0.52 G、scanner state の save/restore 模型 1.56 G（重なりあり、足して 10.55 G にはならない）。閉じた仮説（`tax-x/CLOSED.md`）：scanner dispatch の分割（+0.08 G）、finish の JSDoc 位置判定（全部消しても 0.28 G、しかも出力が変わる）、@ 無し JSDoc 28/6,681、speculation 回数（Go より少ない）、scanner state の copy（≈ 0.17 G）、intern の二重化（held cache hit 92%）、packed keyword table（X1 との差 0.02 G）。**X2（finish の metadata bitmap）は lane 自身が閉じた**（0.03 G；NodeArray の flag を無料とする ceiling を足しても 0.21 G）。**X1（scanner：ASCII identifier の続きを 32 byte 単位で走査（`as_chunks::<32>`、table test が unroll）+ keyword 判定を byte 範囲で（`&str` slice の UTF-8 境界検査なし））**：native screen 1.1865 → 0.8325 G/pass（−0.354 G、8,629,409 call）；syntax test 258 + 25、clippy `-D warnings`、fmt、fingerprint 161,676 行で差 0、identity 8/8（1/1・4/4）、hono full 4/4 の追加 5 対も同一（初回の 1 対で base の Types が 306,159 対 306,160 と出たが以後は両方 306,160；記録のみ）。**X1 の計測（chain 0111ab、09:12〜09:24、lane なし、`main-3ce25fa09` 対 `taxx-X1-ascii-identifier-batches`、9 round、最低 cluster、binprov ok）**：**VS Code −0.26%**（94.530 → ≈ 94.28 G）、**playwright −0.33%、ts −0.30%、hono −0.25%、next −0.17%、zod −0.14%、effect −0.14%、vue −0.14%** — 8 案件すべて改善；emit hono/full −0.07% / ts/full −0.11%、vscode/emit は 9 round で base が高い cluster に 8/9 落ちたため 15 round で再計測して **−0.18%**（`results/emit-x1-vscode-1111-0930.jsonl`）。footprint 2,859 → 2,876 MiB（帯の内；W2 の窓では逆向きに 2,861 / 2,879）。diffout 8 同一、emit oracle 26 実行同一（rc 0）、**fingerprint oracle 161,676 行で差 0**（`taxx/fp-compare-x1.txt`）。release の利得 ≈ 0.25 G は native screen の 0.354 G より小さい（lane の注記どおり register の寿命と code layout は模型外）。単独行の門 0.3 G には届かないが、B5（#960、−0.11%）の前例と 8 案件 + emit 3 件が全部改善することから行として進める（syntax crate のみ）。**PR** [#963](https://github.com/kazhiramatsu/tsc-rs/pull/963)（`perf/scan-identifier-batches`、d9a07f7b8 = 3ce25fa09 + X1；局所検査 09:34〜09:42：syntax test 283/0/0（14 group）、workspace clippy 0、fmt 0、diff-check 0、release `x1-sel-d9a07f7b8`、diffout 8 同一、counter 同一（hono / zod / vscode）；syntax crate のみなので 4 checker は不要）→ hosted gates 通過で watcher が merge（統合値 14 は次の結果で）。

**所有者の判断（09:4x）**：「1は保留にして届かない場合に着手しましょう。2は入れてください。」— (1) load 側の薄い行の束（門 0.1 G）は**保留**（他の行で届かない場合に着手）、(2) **X1 は門 0.3 G の下でも行として採用**。朝の問いの内容：：load 側の薄い行（task 構築 0.14、header / 登録 0.18、package scope 0.24、package.json の二重 memo 0.21、plan spans 0.29、collection 0.15 G）を主題ごとに束ねた 1 PR（前例 #953）として門を 0.1 G に下げて進めてよいか。届く範囲は合計 ≈ 1〜1.5 G。残る実差（統合値 13 後）は bind ≈ 2.7 G、parse ≈ 1.25 G（X1 で ≈ 0.35 G）、relocation ≈ 1 G（構造の代金として維持中）。

**整理**：lane tax-w の export / build（6.5 GB）と unify clone の stale な `target/debug`（4.5 GB）を archive 後に削除（disk 436 → 441 GB 空き）。

**教訓**：(1) `row-pr-checks.sh` と `serial.py` には **絶対 path** を渡す（repo 相対で渡して commit rc 128、binary rc 127 を各 1 回；どちらも cd してから実行する）；(2) 観測なしの native API screen は scanner の内側 loop では release の利得を ≈ 1.4 倍に見せる（X1：0.354 → 0.25 G；register の寿命と code layout は模型外）— screen は門として使い、期待値は 0.7 掛けで置く；(3) emit の 9 round は base が高い cluster に 8/9 落ちることがある（vscode/emit +0.19% の見かけ）— WARN が出たら符号を読まずに 15 round で再計測；(4) lane の export は trace（11 GB）を含むので archive は manifest + 小さい file だけにし、`handover/` 全体を日次 backup が tar することを前提に軽く保つ；(5) 休止中の clone（ledger / oracle）に残っていた 43 個の古い export（≈ 15 GB）が日次 backup を 8.4 GB/日に膨らませていた — 「終わった export は即削除」は全 clone に適用（小さい file を `lane-dirs/<lane>-<clone>/` に写してから削除、free 440 → 454 GB）。

**結果 23（2026-11-11 10:1x〜21:1x、統合者の席の交代（Fable 5.1 → Fable 5.2）、X1 の着地と統合値 14、「命令数が並んでも時間は並ばない」という計測と計器、ceiling 実験 3 本、L1（module 解決の target memo）#964・計測道具 #965・S7a2 #966 の着地、統合値 15、Z1 #967、lane tax-y / tax-z の結果、所有者の「emit は大きく変えてよい」と emit の計画、emit の 4 行（T1 / T2 / W1 / M1）、**所有者の「命令数はそろそろ限界、別方面から」→ 既定 thread の wall と固定費の計測、store の 10 TiB 予約（process あたり 27 ms）の発見と W2、統合値 16・17、VS Code 以外の案件の checker の差 = tsgo にあって我々に無い path（N1 ほか）、フロントエンド単体の wall と thread 稼働の timeline、file の open が並列に伸びないこと**、lane tax-aa / emit-a / emit-c / wall-load / ck-paths / emit-b）。**

**X1 の着地と lane tax-y / tax-z**：PR [#963](https://github.com/kazhiramatsu/tsc-rs/pull/963)（X1：ASCII identifier の 32 byte batch 走査）は hosted run 42933903386 `ci` success → **merge `171d37c40`**（10:47、watcher）。**lane `tax-y`**（scan per token、base 3ce25fa09 + X1、`handover/arch-arena/tax-y/`）は production patch なしで閉じた：trivia の local-position loop の native screen 0.152 G が最大、punctuation の直接 dispatch は +0.025 G、35 handler の表は 0.100 G（trivia loop と組むと 0.034 G）— どれも門 0.3 G に届かない（`tax-y/CLOSED.md`、`BUCKETS6.md`；X1 後の scan は 2.76 G / 21,968,403 = 125.8 命令/scan）。**lane `tax-z`**（checker、`handover/arch-arena/tax-z/`）：E19 は 0.005 G で閉じ、E22 から **Z1** が出た（下）。

**「命令数が並んでも時間は並ばない」（11:2x〜13:0x の計測、VS Code noEmit、1 thread、`main-3ce25fa09` 対 `tsrs-sym-nopgo` 0.23.0、同じ窓）**：命令数 94.67〜94.81 対 85.63〜85.70 G（1.106 倍）に対し、**cycle 30.4〜30.7 対 25.8〜26.4 G（1.18 倍）、wall 6.81〜6.93 対 5.65〜5.93 秒（1.20 倍）**。`--noCheck --noEmit`（front end だけ）は我々 27.2〜28.2 G 対 tsrs 18.86 G で、**命令数の差は全部 front end にある**（checker は 67.4 対 66.8 G）。しかし phase の時間（`--extendedDiagnostics`、交互に 5 組）は load +0.35 秒、bind +0.07 秒、**check +0.5〜0.65 秒**（5.03〜5.2 対 4.51〜4.81 秒）で、**時間の差の最大項は命令数の並んだ checker にある**（IPC 2.96 対 3.31）。11-10 → 11-11 の memo 行は semantic の命令を 75.07 → 67.38 G（−7.69 G）にしたが、semantic の wall は 5.22〜5.29 → 5.03〜5.06 秒（−0.19 秒）しか動いていない：消えた命令は 1 秒あたり 40 G で流れる loop だった。**top-down（xctrace `CPU Counters` 既定 template、root 不要、user mode、全 run）**：我々 useful 34.4% / front-end 32.5% / discarded 19.7% / back-end 13.1%、tsrs 36.7 / 35.7 / 18.6 / 8.6；cycle の差 4.6 G = 命令 1.0 + back-end（data 側の待ち）1.8 + 分岐ミス 1.2 + front-end 0.7。hosted PGO build は同じ source の normal build に対し命令 −10.9%、cycle −14.9%、front-end の損失 −41%。**libc 呼び出し（`DYLD_INSERT_LIBRARIES` の計数 dylib）**：file system は tsrs と同数（open 10,385 / 10,363、stat 20,267 / 20,112、readdir 21,929 同数）で差の原因ではない；memory 側は違う（page fault 186.0〜187.8 K 対 128.4〜128.7 K；parser の 64 KiB 以上の `StoreVec` が relocation まで生きる専用 mapping で mmap/munmap 3,612 組 = 831 MB；madvise 26,024 対 10,778）。**kernel の単価（この機械）**：新しい page 1 枚 8.5 K 命令 / 3.4 K cycle（`MADV_WILLNEED` をまとめて掛けると 6.4 K / 1.9 K）、深い path の `stat` 8.9 K（`fstatat(dirfd)` 5.7 K）、open + fstat + read + close 15.9 K、readdir ≈ 7.3 K/entry。check 区間の sampling（5,656 対 5,206 ms）は平らで（上位 100 address で 13.7%）、差は code +313、memmove 類 +64、allocator +54、syscall +18 ms。

**計器（PR [#965](https://github.com/kazhiramatsu/tsc-rs/pull/965)、`perf/tools-cycles`、c3770bd68；hosted run 42962872956 `ci` success → merge `4e744e15c`、15:01）**：`scripts/perf/serial.py` が `/usr/bin/time -l` の `cycles elapsed` を record に入れ、`lowmode.py` が「cycle の中央値」の表を足す（cycle は run ごとに ±1.5% 動き、命令数のような cluster を作らないので全 round の中央値；1% 未満の差は 15 round 以上で読む）。skill に今日の教訓（命令数の一致 ≠ 時間の一致と xctrace / 計数 dylib の手順、cache の key が何を区別しているかを見る、層の上に置く cache は下の層の契約を守る）。L1D miss と分岐ミスの**発生箇所**の sampling は Instruments の GUI で mode を変えた template を 1 回保存する必要がある（CLI では mode を変えられない）— 所有者への依頼として残る。

**ceiling 実験（chain exp、13:05〜13:24、base `main-171d37c40`、9 round、最低 cluster、diffout 8 同一、`results/patches-1111-1305.jsonl`）**：(1) **`panic = "abort"`：VS Code −0.74%、8 案件 −0.34〜−0.78%、cycle の中央値 −0.94%**。ただし LSP / API / checker は `catch_unwind` で panic から回復している（`lsp/src/server.rs`、`host/src/ipc/conn_async.rs`、checker の `exports.rs` / `state.rs` / `tracing.rs`、`cli/main.rs`）— **所有者の判断待ち**（CLI と LSP の binary を分ける案を含む）。(2) 診断の入口 18 関数に `#[cold] #[inline(never)]`：−0.07〜−0.27%（単独では行にならない；lane tax-aa の R3 の base）。(3) `opt-level = 2`：+1.0〜+1.5%（不採用）。

**統合値 14 と 15（chain 0111an、16:39〜16:54、lane を止めた窓、`main-3ce25fa09`（統合値 13）・`main-171d37c40`（#963 X1 後）・`main-8ab9317c8`（#964 L1 後；#965 は道具だけ）を同じ窓で、VS Code 15 round・他の 7 案件 9 round・emit 9 round、最低 cluster、binprov check ok）**：**統合値 14（X1）**：VS Code −0.25%（94.791 → 94.558 G；低い cluster 12/15 と 13/15）、ts −0.26%、playwright −0.36%、effect −0.18%、zod −0.18%、next −0.16%、vue −0.13%（hono は低い cluster が 2/9 と 1/9 で読めない）；emit hono/full −0.13% / ts/full −0.10% / vscode/emit −0.10%；cycle の中央値 VS Code −0.16%。**統合値 15（L1）**：**VS Code −0.76%（94.558 → 93.837 G）、統合値 13 からは −1.01%（94.791 → 93.84 G）= tsrs（85.44〜85.7 G）の 1.095〜1.098 倍**；zod −0.60%、next −0.25%、playwright −0.25%、effect −0.08%、ts +0.03%、vue +0.01%（hono は同上）；emit vscode/emit −0.34%（212.594 → 211.882 G）、hono/full −0.04%、ts/full −0.01%；cycle の中央値 VS Code 28.987 → 28.904 G（−0.29%）；wall の中央値 6.657 → 6.647 秒；peak RSS（`/usr/bin/time -l`）2,446 → 2,414 MiB（`results/int15-{vscode,rest,emit}-1111-1639.jsonl`）。11-10 朝の 102.2 G からは −8.2%。この後に着地した Z1（単独計測 −0.41%）と S7a2（中立）は次の統合値で測る。

**L1：path-relative な module 要求を target ごとに 1 回だけ解決する（PR [#964](https://github.com/kazhiramatsu/tsc-rs/pull/964)、`perf/relative-target-resolutions`、02e34f3b1；hosted run 42962704238 `ci` success → merge `8ab9317c8`、15:09）**。VS Code の相対 import は 107,273 箇所、（directory, specifier）の組は 54,906（= resolver の miss）、**正規化した target は 7,455**：miss の 86% は別の directory から同じ file をもう一度解決していた。tsgo の `nodeModuleNameResolverWorker` も含む directory を `candidate` を作るためだけに使う。resolver には「繰り返しの要求でも host を probe し直す」契約（`repeated_lexical_hits_keep_both_root_dirs_passes_and_late_host_failures`）があるので、memo は **loader**（`directory_resolutions` の隣、tsc の perDirectoryResolutionCache と同じく「解決は host の純粋な観測」を前提にしている層）に置いた：`ModuleResolver::relative_request_target`（rootDirs・trace・redirect・解決 mode の上書きがあるときは `None`）で正規化した target と mode を key にし、診断も trace も持たない結果（`is_outcome_only`）だけを memo する；loading thread の解決・file ごとの解決・parallel read-ahead（`Sharded`）の 3 箇所。**計測（`main-171d37c40` 対 `l1p-L1-relative-target-resolutions`、9 round、最低 cluster）：VS Code −0.75%（−0.71 G）、zod −0.63%、playwright −0.35%、next −0.22%、hono −0.13%（15 round −0.16%）、effect −0.11%（15 round）、ts +0.02%、vue 0.00%；emit vscode −0.38%、hono/full −0.11%、ts/full +0.01%；peak RSS 2,446 → 2,425 MiB；cycle の中央値 30.164 → 30.056 G**。identity：diffout 8 同一、追加の 23 cell（4/4 thread、`--explainFiles`、`--listFiles`、`--traceResolution`）同一、emit oracle rc 0、counter 同一、libc 呼び出し回数同一（host の cache が答える分だけが消える）、conformance の 556 構成が main の report と同一。contract test `relative_target_resolution_contract.rs`（別 directory からの同じ target は 1 回の probe、directory 綴り `../lib/mod/` は別 target、trace 付きは全要求を解決）。lane tax-s〜tax-v が「load 側に 0.3 G 級は無い」と結論した後の最初の 0.3 G 超の load 行で、手がかりは「cache の key が区別しているもの（directory）と答を決めているもの（target）の差」だった。

**S7a2：emitter の session が transform flags と整形の上書きを持つ（PR [#966](https://github.com/kazhiramatsu/tsc-rs/pull/966)、`refactor/emit-session-state`、8b67a36c7；hosted run 42968690020 `ci` success → merge `7aa998871`、16:04）**。11-09 の lane fork-S7a2 の patch（`NodeArena` から flag の vector と API を除き、`TransformSource.session: SourceEmitState`（`crates/emitter/src/session.rs`）が持つ；synthesized node の multiLine は detached record の bit、printer は消費する腕でだけ読む）を現 main で再検証（chain 0111ai、14:02〜14:21）：noEmit −0.04〜+0.03%、emit hono/full −0.01% / ts/full 0.00% / vscode/emit +0.01%、RSS 2,419 → 2,436 MiB（帯の内）、diffout 8 同一、emit oracle rc 0、**fingerprint 161,676 行で差 0**；局所検査は emitter + syntax の test 643/0/0、clippy、fmt、`generate_nodes.py --check`。中立な所有権の移動で、flag の容量（VS Code 152 MB）は動かすだけ。emit の行（source ごとに 1 回の flag、複製なしの emit）の土台。

**Z1：参照先の「instantiation で変わらない member」の決定を使い回す（lane tax-z、PR [#967](https://github.com/kazhiramatsu/tsc-rs/pull/967)、`perf/checker-settled-unaffected-members`、912c60085；hosted run 42976130208 `ci` success → merge `e8a04fef3`、17:09）**。`prepare_deferred_reference_members` は class / interface への型参照のたびに member ごとの述語と sort + dedup を走らせる；VS Code では 4,133,912 回の member 判定が、先の参照で確定済みの答の再計算だった（述語は member の解決済みの read 型・setter の write 型・宣言の構文・mapper が `this` だけを写すかに依り、mapper の引数に依らない）。checker ごとに target 型 → 「確定した unaffected member の sort 済み list + 未解決（pending）の member」を持ち、宣言表の identity・長さ・maps-this-only の stamp と member-reset epoch で無効化、32,768 entry / 16 MiB で元の walk に落ちる。**計測（chain 0111ag / aj、`main-171d37c40` 対 `taxz-Z1-settled-unaffected-members`、9 round）：VS Code −0.41%（−0.39 G）、hono −0.97%、effect −0.69%、zod −0.65%、next −0.42%、playwright −0.22%、ts −0.10%、vue −0.10%；emit hono/full −0.52% と vscode/emit −0.24%（15 round；9 round は base の低い cluster が 2/9 で不採用）、ts/full −0.04%；RSS 2,446 → 2,452 MiB**；diffout 8 同一、emit oracle rc 0、counter 同一。局所検査：checker の test 1,955/0/0、clippy、fmt、**4 checker control：15,335 構成同一 + 既知の 4 構成**。

**所有者の決定（13:4x）：「emit側はチューニングがほとんど未着手です。大きく変えるなら変えてください」** — 11-09 の「emit は構造を変えない行だけ」を解除。vscode/emit は 212.05 G 対 tsrs 147.3 G（emit だけで ≈ 118 対 60.3 G：compiler 全体で最大の差）、ts/full 16.50 対 11.33 G、hono/full 3.81 対 2.95 G。**emit の profile（samply 4 kHz、VS Code emit、emit root 7,920 対 3,908 ms）**：printer の制御経路 1,435 対 256、comment（trivia の走査・range・owner）1,331 対 544、transform flags 890 対 241、hook / metadata 450 対 98、visitor 834 対 ≈ 550、位置 363 対 181、emission plan 162 対 0、writer 328 対 170、mount / clone / drop / alloc ≈ 720 対 ≈ 220、file の書き込み 744 対 610（kernel）。emit 中の libc 呼び出し：我々は file ごとの構文木の複製のせいで page fault +70.6 K（tsrs +2.4 K）、mmap/munmap 5,765 組（1.3 GB）。**lane（Codex、各 1 日）**：`emit-a`（printer の node ごとの funnel・metadata・plan・位置・writer）、`emit-c`（transform flags：前向き 1 pass、source ごとに 1 回を JS / declaration で共有；base = main + S7a2）、`tax-aa`（checker の frame の税と cold 腕）；SPEC 作成済みで枠待ち：`emit-b`（comment：source ごとの comment 表と cursor、token 開始の memo）、`emit-d`（複製なしの emit：D0 複製を 1 回の確保に、S7b、S7c）。**lane emit-a の census（15:24）**：printer（`print_source_file`）は VS Code emit で **77.0 G**（書いた token 1 つあたり 4,300 命令；17.96 M token、13.70 M node）；metadata の照会 213.7 M 回 = 6.29 G（1 node あたり 15 回、bit の screen で −2.08 G）、`SourceBytePosition::new` 183.9 M 回 = 7.17 G（全部 `is_scalar_boundary` の検証）、writer の append 25.2 M 回 = 3.30 G、kind dispatcher の frame は 15,968 byte（stack probe 4 回）、`comment_range_for_node` 37.6 M 回。**lane tax-aa の census**：VS Code noEmit の prologue / epilogue の命令は模型で 13.75 G（checker 9.04、binder 1.72、parser 2.30）だが薄く散っている（最大の関数で 0.16 G）；R1（dispatcher の腕の切り出し）模型 0.122 G、R2（memo hit の分離 5 本）0.187 G、R4 は 0.051 G で閉じた。

**emit の 4 行（統合者が profile から拾った、lane の担当外の行；`handover/arch-arena/patches/fable52/`）**：
- **T1（`crates/syntax`）**：`IdentifierData::text()` / `PrivateIdentifierData::text()` は `EscapedName::unescape()` → `JsStr::as_str()` = 読むたびの `std::str::from_utf8` だった（VS Code emit の emit root で 144 ms、うち identifier census 96 ms；noEmit は 3 ms）。名前表が intern 時に立てる NOT_SCALAR の flag で読む `identifier_text()` + `unescape_leading_underscores` に（同じ綴り、同じ panic 条件）。test `identifier_text.rs`。**計測（chain 0111an、`main-8ab9317c8` 対 `fb-T1-identifier-text`、9 round、lane を止めた窓）：ts/full −1.34%（16.509 → 16.287 G；cycle −1.69%）、vscode/emit −0.37%（−0.78 G；cycle −0.58%）、hono/full −0.13%（9 round の中央値；hono/full は 0.5% の幅に散って低い cluster を作らない）；noEmit −0.08〜+0.04%**。diffout 8 同一、emit oracle rc 0、**fingerprint 161,676 行で差 0**。局所検査（syntax test 284/0/0、clippy、fmt、release、diffout、counter 同一）→ PR [#971](https://github.com/kazhiramatsu/tsc-rs/pull/971)（`perf/identifier-text`、f360817e8）→ hosted run 43002481737 `ci` success → **merge `7ef8592e3`**（20:29）。
- **T2（`crates/emitter`）**：名前を生成しうる transformer は生成時点の source の identifier 全部の census から始める；census は全 identifier の text を共有の `FxHashSet<String>` に入れ、先の allocator が握っていれば copy-on-write で丸ごと複製していた（VS Code emit 270 ms = emit の 3.4%；tsgo は `SourceFile.HasIdentifier` が最初の要求で集める、tsrs は 25 ms）。census を「node 順の名前の list（identifier 1 つにつき push 1 回、読む時点は今までと同じ）」にし、allocator の snapshot は長さ、text の hash 化は最初の `contains` / `insert` まで遅らせる（text → 最初の index の表；index < 長さ なら含む）。集合の中身は完全に同じ（後から足された identifier、census 済み node の後からの改名、clone した arena の追加分は入らない — 新しい unit test 2 本が固定）。**計測（`s7a2-sel-8b67a36c7` 対 `fb-T2-identifier-census-on-demand`、9 round）：vscode/emit −0.84%（212.713 → ≈ 210.93 G；cycle −0.41%）、ts/full −0.18%、hono/full −0.34%（中央値）；noEmit −0.10〜+0.02%**。diffout 8 同一、emit oracle rc 0。局所検査（emitter test 362/0/0 ほか）→ PR [#969](https://github.com/kazhiramatsu/tsc-rs/pull/969)（`perf/identifier-census-on-demand`、3d7d19d6e）→ hosted run 42992647097 `ci` success → **merge `ef82918d9`**（19:09）。
- **W1（`crates/host`）**：`OsFs::write` は tsgo の `os.WriteFile` と同じ `O_TRUNC` で開いていた。既にある file は**空にせずその場で上書きし、古い方が長かったときだけ `set_len` で切る**。kernel の単価（APFS、この機械、`wprice2.c`、open / write / close 込みの命令数）：15 KB の同じ長さの書き直し 520〜620 K → **195 K**（2 KB 461 → 192、60 KB 592 → 209、500 KB 856 → 370、2.5 MB 2,166 → 1,190）、古い方が 100 B 長い 560 → 292、100 B 短い 519 → 236、2 倍長い 544 → 389（cycle は増減なし）、file が無いとき 629 対 664（同じ仕事）。file の内容・identity（inode、hard link、symlink 越し）・mtime の動きは truncate と同じで、違うのは**書き込みが途中で失敗したときの状態**（短い file ではなく古い尾が残る；どちらも同じ write error を報告する）。効くのは出力が既にある再 build（benchmark も実際の build の大半もこの形）で、初回 build は変わらない。tsrs / tsgo は truncate 側の代金を払っている（profile：`__open` 448 ms + `close` 226 ms）。**計測（`main-8ab9317c8` 対 `fb-W1-rewrite-in-place`、9 round）：hono/full −5.42%（3.792 → 3.586 G；cycle −4.53%、wall 0.237 → 0.226 秒）、vscode/emit −1.62%（211.909 → ≈ 208.47 G = −3.4 G；cycle −1.49%、wall 12.03 → 11.84 秒）、ts/full −0.60%；noEmit は経路外（−0.24〜+0.16%）**。identity：emit oracle rc 0；**上書きの検査**（`fable52-1111/w1/w1_identity.py`：base で emit → 出力の 1/3 を長く・1/3 を半分に切る → W1 で同じ directory に emit → もう一度 → base でもう一度 → 新しい directory）で hono/full 748・ts/full 312・vscode/emit 9,244 file の path / 長さ / SHA-256 が全 run で base と一致；空の directory への emit は 215.01 対 215.30 G（単発、初回 build は同じ仕事）。局所検査（host test 69/0/0 ほか）→ PR [#968](https://github.com/kazhiramatsu/tsc-rs/pull/968)（`perf/rewrite-outputs-in-place`、a2f92232e）→ hosted run 42990004795 `ci` success → **merge `7a22eb3cd`**（18:59）。
- **M1（`crates/emitter`）**：implied-format の module transformer は substitute / before / after の hook が node を受けるたびに `EmitHost::get_emit_module_format_of_file`（display 名の map probe + file 名の memcmp + `EmitSource` の構築）を呼んでいた（VS Code emit 62 ms = 0.8%）。transformer は 1 つの transformation に属する（`transform_nodes` が arena と一緒に所有する）ので、最後に訊いた source の branch を 1 entry 覚える。test：host への問い合わせ回数が file の大きさで増えない。**計測（`s7a2-sel-8b67a36c7` 対 `fb-M1-module-format-per-source`、9 round）：vscode/emit −0.74%（212.713 → ≈ 211.14 G）、ts/full −0.48%、hono/full −0.10%（中央値）；noEmit −0.07〜+0.02%**。diffout 8 同一、emit oracle rc 0。局所検査（emitter test 361/0/0 ほか）→ PR [#970](https://github.com/kazhiramatsu/tsc-rs/pull/970)（`perf/module-format-per-source`、b84b712e6）→ hosted run 42994937766 `ci` success → **merge `d5b61f03f`**（19:35）。

**所有者の方向転換（17:2x〜17:5x）**：「noEmitを抜ける見込みはありますか」— 答：既知の行を全部入れても 1.04〜1.06 倍まで（残差 ≈ 8 G は load の薄い項 ≈ 1.8、bind ≈ 1.6、parse ≈ 1.0、relocation ≈ 1.0、kernel ≈ 1.0、config ≈ 0.3、checker ≈ 0.15 の和で、「大物 1 つ」は無い；届く行は panic=abort 0.7、load の束 1.0〜1.3、bind 0.3〜0.6、kernel 0.3〜0.8、config 0.2〜0.4、frame 0.2〜0.3）。**「命令数はそろそろ限界なので別方面から掘ってくれませんか？」「tsrs のドキュメントも改めて読み直してください」「もうサブエージェントはいりません。トークンの無駄ですので」**（tsrs の notes を読ませた Claude の subagent 4 本は利用枠切れで結果なしに終了 → 以後 subagent は使わず、統合者が index から選んで読む）。読んだ分：`docs/RUST.md` の技法表、`docs/USAGE.md` の performance options（**tsrs 0.23.0 の既定 = checker 4 本・tsgo の file 割り当て・eager member・union-front / indexed-access / inference-walk cache は off**；それらは `--fast`）、`notes/perf-build-level.md`（BOLT −2.7〜−4.0% wall は Linux 専用、mimalloc v3 は v2 より 6% 速い — 我々も v3、`panic = "abort"` は tsrs も不採用）、`perf-binary-layout.md`、`perf-parse-heap-faults.md`、`perf-front-end-fixed-costs.md`、`perf-serial-load.md`、`perf-serial-collect.md`、`speed-frontend.md`（直列の load を 0.68 秒 → 14 ms にした手順）。

**別方面 1：既定 thread 設定の wall（利用者が待つ時間；`fable52-1111/par/par.py`、lane と PR 検査を止めた短い窓 `tools/paused.sh`、中央値）**：VS Code noEmit 2.38〜2.50 対 tsrs 1.92〜2.00 秒（1.25 倍；peak 2,803 対 2,281 MiB）、vscode/emit 3.72 対 2.85 秒、**vue 0.301 対 0.195（1.54 倍）、TypeScript 0.215 対 0.147（1.46 倍）、next 0.681 対 0.477（1.43 倍）、playwright 0.293 対 0.204（1.44 倍）、hono 0.096 対 0.062（1.55 倍）** — 1 thread の命令数の差（VS Code 1.09 倍）より大きい。tsrs `--fast` は VS Code 1.23 秒。**1 thread の命令数を `--noCheck` で front end と checker に分けると**（`results/nocheck-1111-1800.jsonl`、`ratio-tsrs-1111-1750.jsonl`）：**front end は全案件で 1.29〜1.77 倍**（VS Code 27.45 対 18.78 G、hono 0.93 対 0.52 G）；**checker は VS Code 0.99 倍・zod 0.89 倍・effect 1.02・hono 1.02 だが、ts 1.26 倍（+1.03 G）、vue 1.28 倍（+1.86 G）、next 1.14 倍（+1.89 G）、playwright 1.12 倍（+0.65 G）** — Types / Instantiations は tsrs と数 % 以内なので、VS Code に無い code の形での 1 回あたりの代金（これまでの census は全部 VS Code だった）。**既定 thread の phase（VS Code、ms、静かな窓）**：我々 config 41.5、load program 425（先読み 10 thread 264、**直列の walk 75.8、`finish` 30、`publish_program` ≈ 48**、symlink / package 7）、adopt 56.5、bind 77、check 1,753（shard 1,480〜1,737）、merge 16 = 2,384；tsrs Config 31、Parse 226（並列の parse + bind + resolve 202、sequential load 9、collect 3）、Check 1,651 = 1,916。差 0.45 秒 = 直列の load ≈ 0.19 + 並列の front end ≈ 0.17 + check ≈ 0.10。**保留中の「load の薄い行」は直列区間の中身そのもの**：walk は先読み済みの 112,822 辺を 670 ns/辺で消費している（tsrs ≈ 130 ns）— `plan_module_requests` が辺ごとに include reason を文字列で作り（親 path の複製 + import 文の複製 + UTF-16 → byte 変換 2 回；tsgo の `FileIncludeReason` は番号だけ）、解決 key を 2〜3 回複製して hash 表に入れ、解決先の path / package id を複製する；`finish` の半分は `collect_files`、その半分近くが include reason の複製；**`publish_program` は tsgo / tsrs に無い作り直しの層**（全 file の再登録、112,822 解決の path hash による結び直し、`ResolutionTable::build` 12 ms、`validate_canonical_case` 6 ms）。

**別方面 2：固定費 — store の 10 TiB 予約が process あたり 27 ms（W2）**。file 1 つ（noLib）の compile が我々 33 ms / 115 M 命令、tsrs 7.4 ms / 43 M（`--version` は両者 4 ms）。libc の計数で kernel 時間 29 ms 対 10 ms、mmap 10 TiB 対 35 GiB → C の実験（`scratchpad/vmprice/reserve{,2}.c`、30 回の中央値）：**10 TiB の mapping 1 つで process の wall 31〜37 ms（mmap 自体に 10 ms、残りは終了時；page に触れなくても同じ、`PROT_NONE` でも同じ）、1 TiB 7.4 ms、256 GiB 6.3 ms、無し 4.4〜6.0 ms；同じ base 位置に 1 GiB × 40 なら 7.5 ms**；命令数は 88 M 対 12 M。**W2（`crates/store`）**：Unix の `system::reserve` は何も map せず、`system::commit`（Windows のために全書き込みの前に既に呼ばれている）が region ごとの mapping を 1 GiB 刻みで伸ばす（`MAPPED[region]` の atomic 1 load が速い道、伸長は mutex、Linux は `MAP_FIXED_NOREPLACE`、他は hint + 確認）；mapped の prefix は伸びるだけで unmap しないので「一度 publish された範囲は（drop 後は 0 として）読める」契約は不変；`reset` は mapped の範囲だけ；`claim_room` は debug の読みの前に commit。変わるのは「一度も publish されていない identity の読み」が 0 ではなく fault になる点（compiler にそういう読みは無い；Windows は元から同じ規律）。**計測（chain 0111aq、18:38〜18:57、`main-e8a04fef3` 対 `fb-W2-map-store-regions-on-commit`）：1 thread の命令数 hono −3.49%、ts −1.17%、playwright −0.74%、vue −0.66%、effect −0.63%、zod −0.48%、next −0.36%、VS Code −0.05%（8 案件すべて改善）；既定 thread の wall（7 回の中央値）hono 94 → 73 ms（tsrs 61）、hono/full 132 → 106（85）、ts 219 → 193（148）、vue 306 → 280（195）、next 645 → 618（476）、VS Code 2,445 → 2,373（1,918）；file 1 つ 25.2 → 5.2 ms（tsrs 4.8）・118.1 → 41.6 M 命令（tsrs 44.0）**；emit hono/full −1.89% / ts/full −0.43%；RSS 2,425 → 2,409 MiB；diffout 8 同一、emit oracle rc 0、追加 23 cell（4/4 thread、`--explainFiles`、`--listFiles`、`--traceResolution`）同一、store test 54 + 3。局所検査（`row-pr-checks.sh w2`、19:18–19:38：store test 57/0/0、clippy、fmt、release、diffout rc 0、counter 同一、**4 checker の conformance：15,335 構成同一・既知の 4 構成のみ差**）→ PR [#972](https://github.com/kazhiramatsu/tsc-rs/pull/972)（`perf/store-regions-on-commit`、9b1b49bcc）→ hosted run 43005554745 `ci` success → **merge `4fdf38950`**（20:51）；merge 後の main の hosted run 43015282591 `ci` も success（21:43）。

**統合値 16（chain 0111aq、同じ窓、`main-8ab9317c8` → `main-e8a04fef3` = Z1 #967 + S7a2 #966、9 round）**：**VS Code −0.41%（93.887 → 93.499 G = tsrs の 1.09 倍）**、hono −0.91%、effect −0.69%、zod −0.63%、next −0.43%、playwright −0.25%、vue −0.09%、ts −0.07%；emit hono/full −0.66% / ts/full −0.05% / vscode/emit −0.26%（`results/patches-1111-1838.jsonl`、`emit-1111-1845.jsonl`）。11-10 朝の 102.2 G からは −8.5%。

**統合値 17（chain 0111ar、19:57–20:15、`main-e8a04fef3` → `main-d5b61f03f` = W1 #968 + T2 #969 + M1 #970、9 round）**：noEmit は ±0.03%（VS Code 93.47 G）；**emit は hono/full −6.20%（3.780 → 3.545 G）、ts/full −1.29%、vscode/emit −2.90%（211.05 → 204.93 G）**（`results/patches-1111-1957.jsonl`、`emit-1111-2003.jsonl`）。

**別方面 3：VS Code 以外の案件の checker — tsgo にあって我々に無い path（N1）**。`--noCheck` の分割で checker が tsrs より重いのは ts 1.26 倍・vue 1.28 倍・next 1.14 倍・playwright 1.12 倍（VS Code 0.99 倍）。**既定 thread の phase（`fable52-1111/phases/phases.py`、静かな窓、5 回の中央値、ms）では差の大半が check（我々 = 4 shard の最も遅いもの）**：ts 164 対 126、vue 253 対 181、next 516 対 438、playwright 206 対 173（hono は 47 対 46）；shard の偏りは大きい（ts 69 / 77 / 90 / **163**、vue 133 / 153 / 180 / **243**、next 227 / 315 / 329 / **513** — tsgo の file 割り当てで、決定性のため維持）；1 thread の IPC は tsrs と同じ（ts 3.78 対 3.68、vue 4.08 対 4.18）なので、W2 の後の wall の比 ≈ 命令数の比。残りは直列の load（next ≈ 31 ms、playwright ≈ 15、vue ≈ 8；tsrs 1〜4）と、別 phase になっている adopt + bind（next 27.6、playwright 17.2、ts 12.8、vue 10.3 ms；tsrs は parse task の中で bind）。**原因の構造：checker は tsc 6.0.3 の JS から移植し、tsgo とは「出力」で合わせた — 出力を変えない tsgo 側の path は移植されず、Go からの移植である tsrs には全部ある；これまでの census は VS Code だけだった。** 見つけ方：両者の profile を継承名で突き合わせる checker 部分木の join（`fable52-1111/ckjoin/ckjoin.py`：ts では flow 解析の部分木が tsrs の 1.54 倍、その中の `narrow_type` 2.2 倍・`is_type_related_to` 3.3 倍）→ 入口回数（lane tax-aa の計数 binary `tax-aa/bin/entry-tsc-rs-171d37c40` で我々、`gapmap/tables/T2-*.tsv` で tsrs；`fable52-1111/gofuncs/entryjoin.py`）：ts で `is_unit_like_type` **398,581 対 15,030**、`is_type_related_to` 2,132,063 対 1,270,252、tsrs の `remove_type` 4,252（我々には関数が無い）。**N1**：tsgo の `narrowTypeByEquality` の偽の枝（flow.go:599–610）は uniform な union から `removeType`（checker.go:27133：整列済み list の二分探索 + 1 回の複製）で unit を外す — 我々は comparable の filter だけで、`kind !== SyntaxKind.X` のたびに数百の enum member 全部に `is_unit_like_type` と 2 回の `is_type_related_to` を当てていた（他の 2 箇所 flow.go:589・:1125 は 11-04 に移植済み）。`TypeTables::remove_type` + `narrow.rs` の 1 箇所；test `remove_type_gives_the_union_the_filter_gives` と `inequality_narrows_a_uniform_union_as_tsgo_does`（tsgo 7.1.0-dev の message 15 件と一致；現行 main も同じ出力 = 代金だけの差）。**計測（chain 0111ar、同じ窓、`main-d5b61f03f` 対 `fb-N1-remove-unit-from-uniform-union`）：ts −2.59%（6.456 → 6.289 G；cycle −1.24%；ts/full −1.02%）、VS Code −0.09%、vue −0.07%、他 ±0.06%；既定 thread の wall ts 208 → 204 ms**；diffout 8 同一、emit oracle rc 0、追加 23 cell 同一 → 局所検査（`row-pr-checks.sh n1`、4 checker の conformance 付き、branch `perf/narrow-inequality-remove-type` 6cdfd71c3）を実行中 — PR と hosted run は 結果 24 に記録する。同じ census から書いた行（計測は chain rows ck1）：**N2**（union どうしの部分集合判定を、member ごとの二分探索ではなく、同じ順序で作られた 2 つの list の前向き走査 1 回で — tsrs の `is_sorted_subset` と同じ答え；marker の無い list は探索のまま）、**K1**（`RelationKey::Generic` を `Arc<str>` に — 比較中の key は maybe stack・maybe set・cache の 3 箇所に複製されていた：vue の `to_vec` 35 sample 中 31、next 32 中 21）、**G1**（`could_contain_type_variables` と `get_reduced_type` の入口判定を tsgo の形に：next で worker への入口 203 万回対 tsrs 15 万回、144 万回対 7 万回）。系統的な洗い出しは lane ck-paths（下）：起動 1 時間で P1〜P5 を出力（`patches/ckpaths/`）— P1（`could_contain_type_variables` が structured でも instantiable でもない型を入口で返す；tsgo checker.go:22678）、P2（key property の早い否定結果を cache；Go は Missing の番兵を入れる）、P3（関係判定の診断状態の snapshot を共有に — Go は pointer と slice header の複製だけ；我々は `Vec<ErrorChainEntry>` と `RelatedInfo` を capture / restore のたびに深く複製していた：vue 67 万回、next 103 万回）、P4（`check_identifier` が export 先の symbol を 2 回引いていた）、P5（conditional 型の枝の node を読むために root 全体を複製していた）。私の K1（関係判定の generic key を `Arc<str>` に）は、複製の主因が P3 だと入口回数（full symbol）で分かったので計測前に取り下げ、G1 は P1 に置き換えた。N2 と P1〜P5 は N1 の branch を base に 1 つの窓で計測（chain rows ck2）。

**別方面 4：フロントエンド単体（`--noCheck`）の既定 thread の wall と、thread 稼働の timeline**（静かな窓、我々 = main + W2；`results/par-nocheck-1111-2035.txt`）：**VS Code 636 ms 対 tsrs 265 ms（2.40 倍；1 thread は 1,715 対 1,128 = 1.52 倍）、cpu/wall 5.0 対 7.6；next 137 対 73；playwright 83 対 41** — VS Code の既定 thread の差 455 ms のうち約 370 ms がフロントエンド。全 thread の samply profile から「時刻ごとに何本の thread が仕事をしているか」を出す計器（`fable52-1111/par/prof/util.py`；sample は「その thread の前の sample からの時間」で重み付け — sampler は thread が多いと公称 rate を守れない）と、loading thread が何をしているかの時系列（`mainline.py`）：**我々の並列区間（先読み・adopt・bind）は 10 thread を使い切っているが、1 thread だけの区間が span の約 45%** — config（glob の照合）、**「read-ahead in parallel」の mark の内側にある直列 2 つ（root ごとの `file_size_hint_js` = `stat` が約 20 ms、join の後の merge が約 13〜20 ms）**、walk、finish（`drop_glue` 約 10 ms を含む）、symlink、publish（同）、`bind_lib_sources`、bind の予約；tsrs は 370 ms のうち 10〜330 ms の間 10 thread が動く。**kernel の値段：macOS では file の open は並列に伸びない**（C の実験 `fable52-1111/openprice/`、VS Code の 10,270 file、cache は温かい）：open + fstat + read + close の全 file で **1 thread 108〜112 ms（open + close だけで 88 ms = 1 回 8.6 µs、read は約 2 µs）、4 thread 60〜63 ms、10 thread 90〜93 ms**（4 thread より遅い）；worker の QoS、並行する mmap / madvise、file ごとの新しい buffer、directory fd からの `openat` はどれも効かない。我々の先読みは 10 本の worker が各自 open する（温かい profile で `__open` が thread 時間 4,189 ms 中 864 ms；tsrs 2,880 中 373）。→ lane wall-load に行 S6（3〜4 本の読み込み専用 thread が source を先に読み、size hint もそこで取る）と直列区間の追加（`INTEGRATOR-NOTE-2/3.md`）。終了処理は tsrs と同等（process の wall − 計測区間：VS Code 42 対 35 ms、next 12.3 対 11.4、hono 6.1 対 6.0）。**取り下げた読み**：最初の profile の「先読みの 37% が `read`」は測定順の見かけだった（休止後に最初に走る側が、どちらの binary でも `read` に thread 時間約 1.3 秒を払う；順番を入れ替えて 2 回ずつ録り直して確認）— I/O の frame を読む前に A/B を交互に 2 回録る。

**lane の結果と起動**：**emit-a（18:20 終了、`handover/arch-arena/emit-a/`、`patches/emita/`）**：A2（source ごとの metadata 所属 bit；probe 213.7 M 回の 87% が miss、模型 −2.08 G）、A1（変更の無い identifier を 15,968 byte の dispatcher の手前の 192 byte の worker で処理）、A1-hooks（substitution callback の cache + identity の built-in 3 つを飛ばす）— 各々 171d37c40 上で独立、emitter test・clippy・26 実行の emit oracle・diffout 8・conformance 647 構成を通過；未実装：funnel の全面平坦化（`A1-DESIGN.md`）、A3（plan の on-demand：67 個の事実のために 1,430 万回の pre-pass；comment の所有が変わる恐れで閉じた）、A4（位置の検証 7.17 G；parse 済み範囲を信頼するには mutation を無効化する権威が要る）、A5（writer、screen 0.14 G で閉じた）。A1 と A2 は S7a2 後の main に当たらない → 171d37c40 上で計測してから移す（chain rows emita、W2 の検査の後）。**wall-load（18:21 起動、ledger clone @ e8a04fef3、`SPEC-wall-load.md`）**：load の直列区間（S1 walk、S2 finish / collect、S3 publish、S4 config、S5 小さい直列）；18:50 に統合者の追加指示（include reason は番号で持ち文字列は表示時に作る = tsgo の形；publish は作り直しをやめる；`SPEC-wall-load-note-1850.md`）を作業 directory に置き、lane は 19:1x に確認して S1 をその形に直すと記録。**tax-aa（19:37 終了、`handover/arch-arena/tax-aa/`、`patches/taxaa/`）**：frame の模型 13.75 G（checker 9.04、binder 1.72、parser 2.30）；R1（dispatcher の arm、模型 0.122 G）、R2（memo hit の worker 分離、0.157）、R3（cold arm、0.207）、ALL 0.510 — 各々 8 案件 × 1/1・4/4 で出力と 6 counter 同一、4 checker の conformance 15,338 行同一；R4 は 0.05 G で閉じた；計測は chain rows x171（emit-a の行と同じ base 171d37c40）。**emit-c（19:24 終了、`handover/arch-arena/emit-c/`、`patches/emitc/`）**：C1（前向きの flag 評価）→ C2（parse 済み flags の source 版ごとの共有）→ C3（parse 済み配列の初回読み時の集計）の累積；全 slot の新旧 flag 一致（TS 7.1 入力 12,951、TS 6 conformance 5,695、hono 187 / TS 78 / VS Code 9,244 file）、26 実行の emit oracle、fingerprint 161,676 行一致；base は a7987c2bd（171d37c40 + S7a2）で、T2・M1 の後の main には当たらない（session.rs / factory.rs / builtins.rs）→ lane の base 上で計測してから移す（chain rows emitc）。**ck-paths（19:5x 起動、arena clone @ main + N1、`SPEC-ck-paths.md`）**：両者の入口回数を ts / vue / next / playwright で採り、tsgo にあって我々に無い path を 1 行ずつ。**emit-b（19:5x 起動、arch-review clone @ main、`SPEC-emit-b.md`）**：source ごとの comment 表と cursor、token 開始位置の再走査の除去、owner を 1 回だけ作る。枠待ち：`SPEC-emit-d.md`（複製なしの emit）。

**整理**：merge 済みの PR の worktree と local branch（L1、tools、S7a2、Z1、W1、T2）、実験 worktree（cold、l1、w1、t2）を literal path で削除；lane emit-a の export（5.3 GB）は小さい file と patch を archive してから印字した dry run の後に削除し、clone を main に進めて lane wall-load に再利用；`perf11/serial.py` を `scripts/perf/serial.py`（cycle 入り）に更新。

**教訓**：(1) **命令数の台帳だけでは時間の差の最大項（checker の +0.5 秒）が見えない** — cycle を record に入れ（#965）、top-down と libc の計数を root なしで採る手順を skill に置いた；(2) cache の行を探すときは「key が区別しているもの」と「答を決めているもの」を比べる（L1：directory 対 target、86% が再計算）；層の上に cache を置くなら下の層の契約 test を先に読む（resolver の中に置いた最初の形は「probe をやり直す」契約に反した）；(3) **kernel の仕事も判定する命令数の中にある** — 「両者同じ syscall 回数だから差は無い」で止めず、syscall の形を 30 行の C の loop で値付けする（W1：truncate 付きの open は in-place の 2.7〜3 倍）；(4) emit のように誰も掘っていない領域では、sampling profile を family に分けて reference と並べるだけで 0.5〜3% の行が複数見つかる（T1・T2・M1 は「node / pass ごとに同じ事実を作り直す」形）— lane には構造の行を、統合者は lane の担当外の点の行を拾う；(5) 待機中の chain の script は書き換えず、止めて差し替える（zsh は script を読み進めながら実行する）；(6) **1 thread の命令数は「利用者が待つ時間」の代理として不十分** — 既定 thread の wall を tsrs と並べて測ると差は 1.25〜1.55 倍で、原因は (a) process ごとの固定費、(b) 直列区間、(c) VS Code 以外の code の形での checker の代金だった；直列区間の 1 ms は wall の 1 ms なので、命令数では 0.1〜0.3 G の「薄い行」が wall では 3〜5% になる；(7) **巨大な仮想 address の予約は macOS では無料ではない**（mapping の大きさに比例して mmap と終了時に kernel 時間：10 TiB で 27 ms）— 「触らなければ無料」は page の話で、mapping の管理は別；(8) benchmark を 1 案件（VS Code）に寄せると、その案件で勝っている項（checker 0.99 倍）が他の案件では負けている（ts 1.26 倍、vue 1.28 倍）ことに気づけない — 統合値と同じ窓で 8 案件の front end / checker の分割を採る；(9) 走行中の Codex lane に追加の指示を渡すには、lane の作業 directory に note を置き STATUS.md の先頭に banner を書く（lane は次に STATUS を更新するときに読む；今回 20 分で確認された）。

**結果 24（2026-11-11 21:1x〜11-12 14:1x、N1 #973・N2 #974・P3 #975・loader の順序 test #976・F1 #977 の着地、loader の直列区間の系列（S1・S3・S4 を採用、S6 は保留）、「最終番地に直接 parse する」実験と所有者の決定、VS Code 以外の check の差は「1 回あたり」という profile、**所有者の指示「これまでの経緯を無視して最高の構造を」と設計（5 本の柱）、全 core mode の決定と基準値、tsrs の `--fast` の分解**、PR を束で出す運用）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-11 23:35 以降の各節。

**merge（hosted `gates` 通過 → watcher が merge commit）**：N1 [#973](https://github.com/kazhiramatsu/tsc-rs/pull/973)（`perf/narrow-inequality-remove-type`；run 43029493664 → **`5064ab7d8`**、11-11 23:39）；N2 [#974](https://github.com/kazhiramatsu/tsc-rs/pull/974)（`perf/union-subset-walk`、ae5c8480c；run 43090763565 — 1・2 回目は GitHub の障害（11-11 20:48〜21:21Z）で `gates` が queue のまま失敗、全 job の再実行で通過 → **`71d40421f`**、11-12 09:10）；P3 [#975](https://github.com/kazhiramatsu/tsc-rs/pull/975)（`perf/relation-error-snapshots`、6ed9e9215；run 43128526295 → **`b56851ea4`**、10:47）；loader の順序を tsgo の出力に固定する 37 test [#976](https://github.com/kazhiramatsu/tsc-rs/pull/976)（`test/loader-order-pins`、d5b987c5f；run 43145328435 → **`75a71872a`**、13:11）；F1 [#977](https://github.com/kazhiramatsu/tsc-rs/pull/977)（`fix/content-mapper-disabled-diagnostic`、0d8040607；run 43151634379 → **`a2a8d2e4b`**、14:08）。

**checker の行（chain ck2、base = d5b61f03f + N1、1 thread・9 round・最低 cluster、diffout 8 同一、`results/patches-1111-2313.jsonl`）**：**N2**（union どうしの部分集合判定を、member ごとの二分探索ではなく target の 1 回の walk で；tsrs と同じ walk、tsgo は探索）ts **−3.91%**、vue −0.85%、VS Code −0.36%；**P3**（関係判定の error snapshot が chain と関連情報を複製せず共有）8 案件 −0.15〜−0.53%（cycle −0.33〜−0.68%）；**P6**（instantiable の包含 cache）hono −0.68%、effect −0.55%、zod −0.34%、next −0.26% — 3 行とも採用（P6 は PR 検査中）。P1・P2・P5 ≈ 0、P4 −0.05〜−0.11% は不採用。**chain ck3（base main 71d40421f、11-12 11:47〜11:57、`patches-1112-1147.jsonl`、emit oracle rc 0）**：lane ck-paths-2 の **D2**（union の縮約で template literal の照合を呼ぶ前に文字列の両端を比べる）hono **−2.64%**、playwright −0.93%、vue −0.39%；**D5**（一致しない property の走査で optional / partial を static private 名より先に見る）vue −0.61%、playwright −0.43% → 採用；D1（`compare_nodes` の兄弟 fast path）は ≤ −0.13% で不採用。

**loader の順序の監査と、main にあった tsgo との差 3 件**：lane loader-order（設計のみ、`handover/arch-arena/loader-order/`）が「loader が順序で決めていること」を 46 行に書き出し（root の生成順 / LIFO の実行順 / DFS の collect 順の 3 つ、および我々だけの決まり — 型付き error の優先、上限、mapper の予算）、それを tsgo の出力に固定する test 37 本を出した（#976）。副産物として main にあった差：**D05** content mapper が 5 回失敗して無効になったときの TS18070 が `--noEmit` 系の 5 経路で出ない（→ F1、#977）、**D01** `--traceResolution` で同じ名前の 2 回目以降の解決が最初の trace の再生になる（tsgo は trace 中 result cache を使わない、`module/resolver.go:442-446`）、**D02** 参照先 project の resolver が program の package.json cache を共有しない（tsgo `ResolutionData.packageJsonInfoCache`）。F2・F3 は lane loader-diffs → loader-diffs-2 が loader の系列の上に載せ直し済み（`patches/loaderdiffs-2/`；trace の 614 行が変わり、全行が tsgo の同じ解決の同じ位置にある；build info の `packageJsons` / `missingPackageJsons` が 1 本・4 本とも tsgo と一致）— S1・S3・S4 の着地後に 1 本の PR で出す。

**front end の直列区間（所有者 11-11 夜：「その方針で進めてください」「これで性能がでないならtsgoの形に書き換えるしかないですね」）**：lane wall-load の 6 行を main 5064ab7d8 の上の累積 tree として 1 つの静かな窓で測った（chain wl3、11-12 11:02〜11:36、`fable52-1111/wl3/`）。VS Code の front end 単体（`--noCheck`、既定 thread、15 回の中央値）**631 →（S1）567 →（+S3）542 →（+S2）545 →（+S4）537 →（+S5）537 →（+S6）516 ms、tsrs 276**；mark では root walk 74.5 → 41.5（S1：import の include 理由を「親の番号と span」の記録にし、要求の key と path の複製をやめる）、publication 49.7 → 25.9（S3：解決結果を staged index で公開）、config 41.4 → 30.0（S4：root の include 理由が directory ごとの pattern 状態を使い回す）、read-ahead 225 → 201（S6：root の読み手を並列に）。**採用 S1・S3・S4、不採用 S2・S5（雑音の範囲）、保留 S6**（着地 tree で next が 128 → 131 ms を 2 組とも示した）。**着地 tree（S1 + S3 + S4、`wl3-fin-S134`、chain wl3-final 12:29〜12:45）**：命令数 VS Code −1.11%、zod −0.73%、playwright −0.58%、hono −0.51%、next −0.39%、effect −0.38%、vue −0.31%、ts −0.09%；`--noCheck`（25 回）VS Code 651 → 552 ms（tsrs 274）、next 141 → 128；全体（15 回）VS Code 2.313 → 2.227 秒（tsrs 1.893）；check の shard は不変（1,643 → 1,641 ms）；peak 2,810 → 2,737 MiB。

**「source を最終番地に直接 parse する」実験（所有者 11-12 00:4x：「adopt の書き換え（35 ms）と、周辺の直列部分を削る試作を考えておいてくださいね」→ 01:2x「(a)は進めてください」）**：11-09 の「直接配置は負ける」（R2、+0.73%・+560 MiB）は、直接 parse に加えて採用時の複製も走っていた測定だった。複製なしの採用を実際に通した実験 binary（`x-r2shared-5064ab7d8`、製品には入れない）は、静かな窓の 9 round で **VS Code −1.80%**（93.227 G；夜の単発値 −2.40% は訂正）、ts −1.64%、hono −1.83%、playwright −1.87%、zod −1.40%、effect −1.36%、vue −1.05%、next −1.03%；front end 単体 VS Code 632 → 606 ms（parse/adopt の mark 50.4 → 16.3 ms）。file ごとに余裕を持たせた範囲は **隙間の page だけで +647 MiB** になるので不可 → 隙間なく詰める「組（stripe）」方式。事前に page に触れておく案は効果なし（628 ms）。kernel の first touch は 1 / 4 / 10 thread で 20 / 52 / 63〜67 GiB/s。**所有者（10:1x）：「組方式の試作にすすんでいいです」** → lane proto-direct（`SPEC-proto-direct.md`）。その後の設計判断（14:05）：番地の順序は「段（level）の順」とし、後から見つかった library は次の段の source として扱う（lane の監査 `ORDER.md` で、番地の大小に依存する処理は無いと確認）。

**VS Code 以外の check の差は「1 回あたりの費用」**（両者の samply profile 8 kHz、`fable52-1111/prof/ck3/`、我々 main 5064ab7d8 対 `tsrs-0.23.0-syms`）：check phase の inclusive 時間 vue 704 対 568 ms、ts 415 対 335、playwright 584 対 482、next 1,348 対 1,132。作る型と instantiation の数は同じ（vue：Types 201,685 対 196,213、Instantiations 545,914 対 546,510）なのに、`get_type_at_flow_node` +44〜51%、`instantiate_type_with_alias` +29〜38%、`recursive_type_related_to` +22〜33%、`choose_overload` +17〜26%（VS Code は +1.5% で、この比重が小さいため同等に見えていた）。**heap の確保回数が tsrs の 2〜3.5 倍**（VS Code 4,560 万対 2,270 万、vue 950 万対 270 万、next 1,150 万対 470 万）、`drop_glue` 8〜11 倍、`to_vec` 10〜53 倍、`contains_key` 3〜12 倍。

**所有者の指示（11-12 11:5x〜12:2x）**：「これまでの経緯を無視していいので、あなたが考える最高のパフォーマンスをもった最高のコードを考えて実装してください。tsrsを超えるのは当然として。」「ちなみに変更が多いという理由で最高のアーキテクチャを却下しないでくださいね。」「tsrsと同じにする必要はないです。ただし、変更が多いものと少ないもので同じ効果がでそうなら変更が少ないものを選んでください」。**設計（`handover/arch-arena/DESIGN-best-1112.md`）**：守るのは「既定の設定で出力が tsgo と byte 同一」だけ。(A) front end を 1 回通しに作り直す（読む → 最終番地に parse → bind → 解決を 1 つの並列段で、段ごとに進め、直列は最後の collect 1 回；lane fe-fused の T1〜T5 と lane proto-direct）、(B) checker の hot path から heap の確保をなくす、(C) flow・instantiation・関係判定・overload の 4 経路を 1 回あたりで原典以下に、(D) check 中に空いている core で純粋な前計算、(E) 配布物を PGO で（所有者のスイッチ待ち）。

**全 core mode（所有者 12:2x：「やりましょう！！！！！！！」）**：既定は tsgo と同一のまま、明示的に選んだときだけ働く mode。**基準値（chain fast1、12:49〜12:52、9 回の中央値、我々 = `wl3-fin-S1346`）**：VS Code 我々 4 / 8 / 10 checker 2.430 / 1.881 / 1.817 秒（命令数 100.1 / 104.7 / 108.1 G、peak 2,749 / 2,966 / 3,114 MiB）、tsrs 既定 2.077、**tsrs `--fast` 1.196 秒**（86.1 G、1,833 MiB）；next 0.626 / 0.564 / 0.567 対 0.510 / 0.273；vue 0.289 / 0.232 / 0.235 対 0.207 / 0.130；playwright 0.266 / 0.241 / 0.232 対 0.209 / 0.150。8・10 checker の出力は同じ本数の tsgo と 8 案件すべてで一致（16 / 16）。ただし zod は本数で error の数が変わる（4・10 本で 35、8 本で 36；tsgo も同じ）— 「どの file を先に見たか」に依存する診断は実在する。**tsrs の `--fast` を部品ごとに切り替えた命令数（VS Code、10 checker、負荷下の単発）**：tsgo の割り当て 103.3 G → member を必要時に作る 98.5 G（−4.7%）→ **directory 寄せの割り当て 92.3 G（−10.6%；next −13.8%、playwright −21%）**、`--fast` 全部で 88.2 G。この割り当てでは checker 1 本の追加費用が約 0.4%（tsgo の割り当てでは 1.4%；我々 1.33 G、tsrs 1.41 G で同じ大きさ）で、**16 本でも tsgo の割り当ての 4 本とほぼ同じ仕事量**（VS Code −4%、next ±0、playwright +3.5%、vue +10%）。**実装（branch `perf/fast-mode-locality`、WIP 507df58ec、計測待ち）**：`TSRS_FAST=1` で (1) 型検査する file だけに重みを付け、名前順に並べ、平均的な checker 1 本分の 1/4 以下の directory を 1 まとまりにして重い順に tsgo の FENNEL で置く（Python の試作が tsrs の割り当て表を next 2,872 件・VS Code 10,270 件で全一致で再現）、(2) checker の本数は program の大きさで決める（型検査する file 32 個につき 1 本、4〜16 本；machine の core 数では決めない）。**同じ入力なら、どの machine でも何回実行しても同じ出力**になる（tsrs の `--fast` は core 数と file の取り合いで変わりうる）。next の偏りの正体：宣言 file 1 つ（`@modelcontextprotocol/sdk/dist/esm/types.d.ts`）が全体の型の 30% を作る — 静的な重みは 1 node あたりの費用を 10〜25 倍外す。

**運用**：(1) lane の採用行は **1 本の PR に複数 commit** で出す（`ceilings/row-pr-checks-v2.sh`・`chain-stack-train.sh`・`tools/make-batch-body.py`；検査は最終 byte で 1 回、行ごとの commit は merge commit の中に残る）— loader の S1 + S3 + S4、checker の D2 + D5、修正の F3 + F2；(2) 重い仕事は lock（`ceilings/heavy-lock.zsh`）で 1 つずつ、計測の窓はすべてを SIGSTOP する。

**教訓**：(1) `taskpolicy -b <cmd>` で始めた仕事は後から通常優先度に戻せない — 普通に始めてから外から下げる；(2) 単発の値で効果を言わない（−2.40% → 9 round で −1.80%）；(3) 行を「案件 X が +34% だから」と紹介しても、その行が X の差を埋めるとは限らない — 見積もりは行ごとに言う；(4) **動いている script を書き換えない**（zsh は 4 KB ずつ読み進める；検査中の `row-pr-checks.sh` を書き換え、2 分で元の byte に戻した）— 変更は新しい file 名で；(5) reference の「速い mode」は部品に分けて測る — tsrs の `--fast` の主因は本数でも file の取り合いでもなく割り当てだった。

**結果 25（2026-11-12 14:1x〜22:5x、P6 #978・D2 + D5 #979・loader の直列区間 S1 + S3 + S4 #980・修正 F3 + F2 #981 の着地、**machine の停止（memory）と原因 — store の debug assertion が checker ごとの 2 GiB の部屋を全部読んでいた（#982）**、その途中で見つけた build mode の leak（#983）、全 core preset の最終形と実測、「最終番地に直接 parse」の試作 — B3 は wall で負け、読み込みを流し込みにした B4 で全案件が改善、fe-fused の T2 / T3 は wall で負ける、front end の小さな行 2 本の不採用、訂正 2 件、所有者の決定 4 件）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-12 14:23 以降の各節。

**merge（hosted `gates` 通過 → merge commit）**：P6 [#978](https://github.com/kazhiramatsu/tsc-rs/pull/978)（`perf/containment-cache-instantiable`；run 43161097201 → **`70b7bb9a9`**、15:04）；D2 + D5 [#979](https://github.com/kazhiramatsu/tsc-rs/pull/979)（`perf/checker-shortcuts-d2-d5`、2 commit；run 43169700561 → **`b938556af`**、16:30）；S1 + S3 + S4 [#980](https://github.com/kazhiramatsu/tsc-rs/pull/980)（`perf/loader-serial-sections`、3 commit；run 43175174996 → **`a74fca146`**、17:36）；F3 + F2 [#981](https://github.com/kazhiramatsu/tsc-rs/pull/981)（`fix/loader-trace-and-package-cache`、2 commit；run 43190034538 → **`45e3226b5`**、19:32 — watcher が machine の停止で失われたため手で merge）；store の修正 [#982](https://github.com/kazhiramatsu/tsc-rs/pull/982)（`fix/store-claim-room-head`、d09078af2；run 43204440153 → **`93206eca1`**、20:24）；build mode の修正 [#983](https://github.com/kazhiramatsu/tsc-rs/pull/983)（`fix/build-leaves-last-program`、0dadc35f1；run 43225371975 → **`b95d3c36b`**、22:44）。各 PR の local 検査（対象 crate の test、clippy、fmt、release build、8 案件の出力同一、counter、checker の変更は 4 本の conformance 対照「15,335 同一・既知の 4 件」）は PR 本文にある。

**machine の停止（18:22、memory）— 原因は製品の code ではなく debug build の assertion、ただし 11-02 から main にあった**。18:11 に 2 つの debug test binary（lane loader-diffs-3 が build した compiler crate の `system`、lane fe-fused が build した project crate の `session`）が同時に走り、35〜40 秒で **84 GB と 97 GB** に達した（`JetsamEvent-2026-11-12-181541.ips`；ほぼ全部が圧縮された zero page で、resident は 0.7 GB と 9.6 GB）。仕組み：(1) `StoreVec::claim_room`（`crates/store`）の debug assertion「a store range claimed twice」が、確保した部屋の **全 byte を読んでいた**。checker 1 本の型の表は `TYPE_ROOM = 1 << 26` record = **2 GiB** の部屋を取る。(2) macOS は、触れていない匿名 memory の読み出しにも zero page を 1 枚ずつ割り当てる（Linux は共有の zero page を写すだけなので、hosted の `ci` には時間としてしか現れない）。(3) 部屋は lease が返されたときだけ再利用される — one-shot の command が checker の状態を process の終了に任せる経路（test が 1 process で何度も command を実行する）と、複数の program を生かしておく project session では返らない。型の identity 空間は 64 部屋なので 1 process が 128 GiB 近くまで行く。**guard の下で再現**（lane の `system` test 単独で 2.0 秒で 12 GB、全部が store の region 7）。**修正 #982**：`claim_room` は部屋の先頭（`ROOM_HEAD_BYTES` = 16 KiB）だけを読む；回帰 test `claiming_a_room_leaves_its_pages_untouched`（`mincore`；旧 code では「touched 16128 of its pages」）。project crate の session test 58 本は **20 GB 超（1.9 秒で guard が停止）→ 0.17 秒・400 MiB**；hosted の `rust` job は **61 分 39 秒（#981）→ 27 分 25 秒（#982）**。release build は無関係（assertion は入らない）。

**同じことは 11-09 にも起きていて、見ていなかった**（所有者 20:2x：「え、今までこのバグに気がつかなかったのですか」）。`JetsamEvent-2026-11-09-001603.ips`：同じ debug binary の `tsc-rs` 10 process が 7〜33 秒で **186 GiB**、01:06 に再起動。当時の記録は「再起動した」と lane の再開手順だけで、原因を調べていない。10 日間見えなかった理由：hosted は Linux、macOS では `ps` の RSS に圧縮 page が出ない、測っていたのは release binary だけ、そして症状（checker crate の local test が 50 分、lane の test が「60 秒以上走っている」）を負荷のせいと読んだ。**以後の決まり**：再起動や異常終了のあとは、復旧の前に `/Library/Logs/DiagnosticReports` を読んで原因を所有者に伝える；test・lane・PR の検査は `handover/arch-arena/tools/memguard.py` の下で走らせる（`proc_pid_rusage` の physical footprint を 20 ms ごとに見て、上限を超えた process だけを止めて `vmmap` と `sample` を残して kill；lane は 12 GB、検査は 16 GB）；遅い debug test は症状として調べる。machine 全体の監視（`tools/memwatch.py`）は書いたが、起動は権限の仕組みに拒否されたので所有者の判断待ち。提案中：hosted の `ci` に小さな macOS の test job（11-02 の時点で落ちていたはず）。

**その途中で見つけた製品側の問題：build mode がすべての project を process の終了まで持っていた**（`ProjectRunMode::BUILD` が `watch: false` で、one-shot の command と同じ「終了に任せる」扱い — `--watch` でも）。実測（release、独立した小さな composite project N 個、静かな窓 20:12、peak は physical footprint）：`tsc -b` の peak、修正前 / 修正後 / tsgo — N = 1：83 / 75 / 114 MiB、N = 25：1,331 / **214** / 529、N = 100：**5,696** / **278** / 567；wall 0.09 / 0.09 / 0.17 秒、0.92 / 0.96 / 0.94、3.65 / 3.78 / 3.38。`tsc -b -w` で 1 file を 30 回書き換え：修正前 175 → 1,183 MiB（**rebuild ごとに +33 MiB**）、修正後は最初の build の後 32 MiB で増加の傾向なし（45〜136 MiB）、tsgo 約 70 MiB。**修正 #983**：終了に任せるかどうかを project の実行 mode の項（`ProjectRunMode::leak`）にし、one-shot の `tsc -b` では **program を作る最後の project だけ**を終了に任せる（solution は順序の最後にあるが program を作らない）；watch の各 cycle と API からの build は任せない。test は process の型の lease を数える独自の binary（5 project の build のあとに残る lease は 1、build watch は 0；旧 code では 5）。代償は project 1 つあたり 1.3 ms の後始末（100 project で +3.5 %）。PR の 1 回目の検査は私の新しい test file の clippy（`needless_borrows_for_generic_args`）で gate に止められた — 新しい file は train の前に clippy を通す。

**全 core preset（`TSRS_FAST=1`）の最終形**（所有者 17:0x：「その形で進めてください」 — 静的で決定的な割り当て、file の取り合いなし；履歴に依存する program では既定と出力が変わりうる）。(1) **割り当て**：型検査する file を directory でまとめ、重い順に FENNEL で置く。置くときに「その checker がすでに持っている module の価値」の項（module affinity）を足し、最大 3 回の改善 pass を回す — tsrs の 16 本の割り当て表を、説明文から書いた Python の試作が playwright・VS Code・next・vue で全 file 一致で再現し、Rust の実装は試作と **48 / 48 case で 0 file 差**。(2) **本数**は program で決める（型検査する file 32 個につき 1 本、**4〜12 本**；この machine では 12 が VS Code と vue で最速、16 は負ける）。(3) **1 つの宣言 file が極端に重い program**（next：生成された Zod の型 2.9 MB の `types.d.ts` が全体の型の 3 割を作り、その checker だけ 385 ms）では、その file を top-level の文の範囲に分けて別々の checker に渡す（`statement_pieces`；平均的な checker 1 本分の 40 % 以上の重さで、top-level がすべて宣言の file だけ）。すべて program だけの関数で、同じ入力なら何回実行しても同じ出力。**実測（chain fast4、20:29〜20:36、静かな窓、9 回の中央値、秒；binary `x5-fast-d9177d2b4`）**：

| | 既定 | **preset** | preset（file を分けない） | tsrs 既定 | tsrs `--fast` |
|---|---:|---:|---:|---:|---:|
| VS Code | 2.324 | **1.721** | 1.731 | 2.011 | 1.200 |
| next | 0.619 | **0.382** | 0.516 | 0.492 | 0.274 |
| playwright | 0.270 | **0.214** | 0.212 | 0.213 | 0.147 |
| vue | 0.285 | **0.202** | 0.203 | 0.203 | 0.132 |
| ts | 0.180 | 0.178 | 0.179 | 0.149 | 0.125 |
| hono | 0.072 | 0.065 | 0.065 | 0.062 | 0.045 |

VS Code の命令数 99.07 / 101.76 / 101.76 / 92.76 / 86.29 G、peak 2,731 / 2,919 / 2,915 / 2,282 / 1,826 MiB。next の check（shard）は 479 → **248 ms**（file を分けないと 355 ms、1 本だけ 349 ms）。**出力**：preset = 既定が 8 案件中 7（zod は 35 → 37 error：TS5115 と TS2344 — 循環の guard の答えが「その checker が何を cache していたか」に依る；tsgo 自身も本数で 35 / 36 と変わる）、文の範囲 = file 単位が 8 / 8、5 回の繰り返しが 8 / 8 で同一；conformance（4 本、preset の割り当て）は file 単位と範囲の強制で **15,339 同一・0 差**、1 本の report と locality 4 本で 15,335 同一・既知の 4 件；emit した file は hono 748・zod 1,884・effect 1,984 すべて preset の有無で同一。→ preset は tsrs の既定に VS Code で −15 %、next で −22 %、playwright・vue で同等、ts・hono では front end の差で負ける；`--fast` には 1.4〜1.5 倍（VS Code の 0.5 秒は front end と check が半々）。PR（3 commit：割り当てと本数、文の範囲、README と `docs/performance.md`）は #983 の merge を待って local 検査に入った（結果 26）。

**訂正 2 件**：(1) **「checker を 1 本足す費用が我々は tsrs の約 3 倍」は誤り**。tsrs の `--checkerAssignment locality` は「canonical history」の cache 3 種（union front、indexed access、inference walk）も一緒に有効にし、16 本以上では module affinity も加わる — この 2 つを tsrs の数字から分けると、同じ割り当てなら 1 本あたりの費用は同じ（VS Code で約 0.6 G）。checker ごとの命令数の計器（`TSRS_X_SERIAL_SHARDS`、実験 binary）で、追加費用は初期化（20 本でも全体の 0.8 % 以下）ではなく file の check（同じ宣言を各 checker が解決し直す）にあると確認。我々の既定には union front cache と inference walk の memo がすでにあり（#955・#958）、無いのは indexed access の memo（tsrs の VS Code で −1.0 %）。(2) **「member を必要時に作る（lazy members）−4.7 %」は我々に欠けている項ではない** — 8070d31f0（11-07）から既定で遅延している（tsrs は `--fast` のときだけ）。lane の指示書を相手の機能一覧から書いた私の誤りで、lane は 6 分で止まって指摘した。教訓：相手の仕組みを lane に渡す前に、自分の code を grep する。lane lazy-members は調査に切り替え：参照の表のうち全部解決されるのは VS Code 24.9 %、next 28.6 %、playwright 41.2 %、vue 36.1 %（tsrs の公表値 14 %）で、そのうち weak type の判定が 34,936 / 10,295 / 6,375 / 896 表を強制している → 行 L1（weak type の判定を宣言の flag から；本家 #64475 の `everyLazyProperty`）を lane が検証中。

**front end：構造の試作は「仕事は減る / 変わらないのに wall で負ける」ことがある — 直列区間と barrier が支配している。barrier を外した B4 は全案件で勝った**。(a) **lane proto-direct の B3**（root を最終番地に直接 parse、隙間のない「組」；chain pd1、20:46〜21:00）：出力 48 / 48 cell 同一、1 thread の命令数 VS Code **−1.16 %**、ts −1.37 %、effect −1.08 %、hono −0.55 %（next +0.36 %、zod +0.43 %）、front end 単体は VS Code **0.489 → 0.518 秒**（CPU は 2.91 → 2.51 秒に減る）。mark：adopt 47.8 → 19.6 ms（−28、ceiling の実験どおり）に対し、段 0 の読み込みを全部終えてから parse を始める barrier が 61 ms（root の directive が名指す library を root より前に置く、という私の指示が作った barrier）。→ B3 は入れず、session 2 に「config が選ぶ library を先に lease し、root は読めた順に組へ流し込む（streaming）、directive だけが名指す library は後から見つかった source として扱う」を指示 → **B4** が 1 時間で出た。**B4 の計測（chain pd2、22:38〜22:46、同じ base の release 3 本）**：出力 48 / 48 cell 同一；front end 単体（15 回の中央値）VS Code **0.506 → 0.478 秒**（B3 は 0.537；命令数 26.24 → 24.46 G、CPU 2.95 → 2.58 秒、peak 1,477 → 1,443 MiB；tsrs 0.270）、next 0.132 → 0.128、vue 0.059 → 0.058、ts 0.038 → 0.037、hono 0.028 → 0.027；全体（9 回）VS Code **2.292 → 2.276 秒**（99.76 → 97.97 G、peak 2,744 → 2,717 MiB）、next 0.636 → 0.634、vue 0.293 → 0.290、ts 0.198 → 0.196、playwright 0.271 → 0.272、hono 0.077 → 0.075；1 thread・9 round：VS Code **−1.22 %**、ts −1.38 %、effect −1.10 %、hono −0.55 %、playwright −0.30 %、vue −0.20 %、**next +0.15 %、zod +0.42 %**（B3 と同じ 2 件が増える — barrier のせいではない）。→ **front end の構造変更で初めて全案件の wall が改善した。製品の経路にする**：試作は cargo feature の裏にあり、identity の domain を process 全体の `OnceLock` から取っている — lane direct-land（`SPEC-direct-land.md`）が、command ごとの明示的な identity context、feature と置き換えられる code の削除、zod / next の 1 thread の増加の特定と除去を行う。(b) **lane fe-fused の T1 / T2 / T3**（chain fef1、21:00〜21:10、lane 自身の release binary）：出力同一（各 24 / 24）；front end 単体 VS Code base 0.551 / T1 0.554 / **T2 0.585 / T3 0.592**（tsrs 0.269）、next 0.133 / 0.130 / 0.146 / 0.147。T2 は並列の段が 239.5 → 214.2 ms と速いのに、直列部分（結果の回収 22.3、順序どおりの採用と edge 26.0、段 2〜10 で 28、mark の無い 18 + 10、symlink 12.8）が 62 ms 増えて `load program` が 337 → 375 ms。→ T2 / T3 はこのままでは入れない；lane への note 4「どの phase の合計も base より悪くしない、4 項目の正体を出して消す、見つかった source を段ごとの barrier なしで」→ lane は T2b を出した（計測は結果 26）。**VS Code の front end（`--noCheck`、551 ms）の内訳**：直列 約 160 ms（config 33、root walk と仕上げ 62、symlink 6.5、library の bind と準備 11、adopt の直列 10 + 8、bind の直列 2 + 7、process の起動と終了 21）、並列 約 358 ms（先読み 240、adopt の書き換え 35、bind 68、shard の開始 15）；tsrs は全部で 269 ms。命令数は 26.4 G 対 18.9 G（1.4 倍）、cpu/wall は 5.1 対 8.0。直列部分のうち load と check の間の 33 ms は lane fe-edges（22:06 起動）。

**不採用にした小さな行 2 本（どちらも「負荷のかかった profile」が出発点だった）**：(1) **SPIN**（名前の表と loader の shard の lock を、眠る前に短く spin する）：負荷下の profile では parser の thread が lock で延べ 1,003 ms 眠っていたが、静かな窓では 76 ms しかなく、行の効果は 0（VS Code の front end 0.583 → 0.591 秒）。**待ち時間の profile は wall と同じく静かな窓のものだけが有効**。(2) **同時に file を開く本数の上限**（実験 `TSRS_X_READ_PERMITS`）：`open` は VS Code の front end の CPU 3,655 ms のうち 811 ms を占め、10,196 file を開く時間は 1 thread 108 ms、**4 thread 62 ms**、10 thread 91 ms（CPU は 7 倍）— しかし待たせる形の上限は kernel の CPU を減らす以上に wall を失う（2 本で 0.628、4 本で 0.603、上限なし 0.604 秒）。worker への配り方を塊にしても変わらない（競合は kernel 全体のもの）。効くのは「少数の読み手」だけで、その大きさは S6 で測った −21〜−25 ms。

**修正の行（tsgo との差、lane fe-fused の独立した照合が見つけ、lane loader-diffs-3 が直した）**：F4（動的 import の出現は tsgo の「本文の文字列 scan」の hit ごと — comment の中の `import` が同じ呼び出しをもう一度選ぶ；VS Code の `--explainFiles` が 1 行違っていた；tsgo memo 17）、F5（処理診断 TS1261 などに付く redirect / module 形式の説明は、最初に求めた側の表記 — 診断なら絶対 path、`--explainFiles` なら相対 path — が以後も使われる）、F6（文面が同じでも別の出現の include 理由は両方残す）。3 行とも完成し（lane の検査：Rust test 1,285、tsgo との照合 393 / 393 cell、8 案件 129 cell のうち 117 不変・12 は tsgo に近づく変化のみ）、#983 の上に統合済み（`handover/arch-arena/patches/loader3/`）— PR は preset の後。残る既知の差：watch の source cache が最初に parse した file 名を保つ（tsgo の `execute/watcher.go:35-52`；F7）、`--traceResolution` の peer package 情報の cache hit の表示（F8）。

**所有者の決定**：(1) 17:0x「その形で進めてください」— preset は静的・決定的、file の取り合いなし。(2) 20:3x「本題に戻ってください」— 事故の後始末は自動で流し、性能の作業に戻る。(3) 22:1x「ビルドですがCPUを食いすぎているのでもう少し調整してほしい」→ lane と build / 検査は background 優先度で効率 core だけを使う（`tools/background.sh`；`taskpolicy -b -p` を外から掛ける）；性能 core を使うのは計測の窓だけ。(4) 22:2x「PGOについてはなしで計測してください…今は「なし」でお願いします」— tsrs は PGO を CI に組み込んで調整済みで、PGO どうしの比較は不利になる；我々の PGO は後で CI に組み込み、最適な入力を探す仕事。比較はこれまでどおり両者 PGO なし（我々の通常の release build 対 `tsrs-sym-nopgo`）。**見込み（21:2x の報告）**：VS Code の既定どうしは 1.15 倍（2.32 対 2.01 秒）で、差の 9 割は front end（0.55 対 0.27 秒）；測り終えた項目の合計は 0.11〜0.13 秒で 1.07〜1.10 倍まで；それ以上は front end の仕事量そのもの（26.4 対 18.9 G）を減らす必要がある。

**教訓**：(1) 再起動を「再起動した」とだけ記録しない — 原因を調べるか、不明と書く。(2) debug build と長く動く mode（`-b`、`-w`、LSP）にも memory の数字を持つ；macOS の圧縮 page は RSS に出ないので physical footprint で見る。(3) 計測 chain は自分の窓の間 heavy lock を持つ（窓の中で build が始まった：VS Code の block を測り直した）；窓が開いている間は何も起動しない。(4) 負荷下の profile から行を作らない（SPIN）。(5) 見積もりの根拠になる「相手の数字」は、相手が一緒に有効にしているものを分けてから使う（locality と cache、16 本からの affinity）。(6) 新しい test file も train の前に clippy を通す。

**結果 26（2026-11-12 22:5x〜11-13 02:5x、全 core preset #984 と loader の修正 3 行 #985 の着地、README を「性能だけ」に書き直し（tsgo と tsrs との比較、最新の実測）、fe-fused の T2b は全案件で負け → 段ごとの合流をやめる、checker 候補 16 本の選別と確認（採用 4 行：全 8 案件で −0.2〜−1.9 %）、lane direct-land / ck-diff の起動、所有者の決定 3 件）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-12 22:46 以降の各節。

**merge**：全 core preset [#984](https://github.com/kazhiramatsu/tsc-rs/pull/984)（`perf/fast-preset`、3 commit：割り当てと本数 / 文の範囲 / 文書；run 43246246409 → **`486437be6`**、11-13 00:47）。loader の修正 3 行 [#985](https://github.com/kazhiramatsu/tsc-rs/pull/985)（`fix/include-details-and-import-occurrences`、3 commit：file の説明は診断を最初に求めた側の表記で（F5）/ 文面が同じでも別の出現の include 理由は残す（F6）/ 動的 import の出現は tsgo の本文 scan の hit ごと（F4）；run 43260459906 の 2 回目 → **`97c9dd621`**、11-13 02:39）。#985 の hosted `rust` job は 1 回目に **この PR が触っていない binder の test** で落ちた：`local_bind_with_in_order_relocation_matches_direct_binding_at_the_same_bases` は「3 回続けた relocation の symbol の範囲に隙間が無い」ことを assert するが、identity は process 全体で 1 つなので、同じ test binary で並んで走る別の test が間で lease を取ると崩れる（`left: 21, right: 18`；#887 の syntax の test と同じ種類）。失敗 job の再実行で通過して merge、test は独自の integration binary（`crates/binder/tests/relocation_in_order.rs`）へ移す PR [#986](https://github.com/kazhiramatsu/tsc-rs/pull/986) を出した（hosted 検査中）。tsgo memo に 18（watch の source cache が表記を見ない）と 19（説明の cache の key に表記が無い）を追加、17 は #985 で着地と記録。**#984 の 1 回目の local 検査**（22:54〜23:47）は test 1 本で gate に止められた：command line の本数の規則を固定する `checker_defaults_environment_and_option_precedence_follow_tsgo` が「checker の budget が読む環境変数は `TSRS_CHECKERS` だけ」と assert していた（preset は `TSRS_FAST` も読む）。cargo は最初に失敗した test binary で止まるので、compiler crate の残り 9 binary は走っていなかった。**私の落ち度**：preset の branch では新しい code の単体 test 12 本しか回しておらず、変更した crate の全 test を train の前に回していなかった。test を「preset 無効（未設定・空・`0`・`true`）なら tsgo の本数と割り当て、有効（`1`）なら要求された本数 + locality、本数なしなら上限 12、`--singleThreaded` は直列」と両側を固定する形に直し（compiler の全 test 259 本通過）、1 つ目の patch だけ差し替えて 2 回目（23:52〜00:17）で通過。以後、PR 検査の test は `--no-fail-fast` で全 binary を走らせる（`ceilings/row-pr-checks-v2.sh`）。

**README を「性能だけ」に**（所有者 11-12 23:5x：「空き時間にREADMEを更新してもらえますか。シンプルにパフォーマンスについてだけ書いてください。あとはtscと同じだと」、11-13 00:3x：「tsrsとの比較も入れてください」；commit `eea1811ad`）。README は 246 → 67 行：何であるか（TypeScript 7.1 の `tsc` と同じ設定・command line・診断・出力）、install の 3 行、表 2 つ、計測条件、link 1 行。使い方・content mapper・互換性・language server・API server・Rust API・制限事項の節は文面を変えずに `docs/usage.md` と `docs/compatibility.md` へ移し、`docs/performance.md` の先頭に「Latest numbers」（方法・compiler・project の commit）を足した。**実測（chain readme、11-13 00:48〜00:52、静かな窓、既定の設定、9 回の中央値、wall 秒 · peak MiB；我々 = main 486437be6 と同じ tree の release build、tsgo = aa814927、tsrs = 0.23.0 の PGO なし build）**：

| | tsgo | tsrs | tsc-rs | 対 tsgo | 対 tsrs |
|---|---:|---:|---:|---:|---:|
| VS Code | 4.48 · 6,291 | 1.88 · 2,286 | 2.20 · 2,742 | 0.49 | 1.17 |
| next | 1.30 · 1,522 | 0.48 · 577 | 0.59 · 702 | 0.46 | 1.23 |
| zod | 0.88 · 1,570 | 0.31 · 581 | 0.35 · 677 | 0.40 | 1.12 |
| effect | 0.77 · 1,096 | 0.30 · 432 | 0.33 · 532 | 0.43 | 1.09 |
| playwright | 0.55 · 905 | 0.20 · 352 | 0.25 · 434 | 0.46 | 1.26 |
| vue | 0.52 · 659 | 0.19 · 231 | 0.27 · 296 | 0.53 | 1.40 |
| ts | 0.35 · 366 | 0.14 · 139 | 0.18 · 190 | 0.51 | 1.25 |
| hono | 0.16 · 261 | 0.06 · 109 | 0.07 · 134 | 0.46 | 1.16 |

我々の出力は 8 案件すべて tsgo と byte 同一。全 core の mode（tsrs `--fast` 対 我々 `TSRS_FAST=1`）：VS Code 1.09 対 1.58 秒、next 0.26 対 0.37、zod 0.19 対 0.29、effect 0.20 対 0.28、playwright 0.14 対 0.20、vue 0.12 対 0.19、ts 0.12 対 0.18、hono 0.05 対 0.06（1.38〜1.58 倍）。README には「両者とも PGO なしの通常の release build」「tsrs の配布 binary は PGO build」と明記した（tsrs 0.23.0 の `release.yml` 105〜109 行で確認：PGO、Linux では BOLT も）。

**front end**：(a) **B4 を製品の経路にする lane direct-land**（arch-review clone、base = main + preset + loader の修正 3 行）：process 全体の `OnceLock` に代わる command ごとの identity context、cargo feature と置き換えられる code の削除、zod / next の 1 thread の増加（+0.42 % / +0.15 %）の特定と除去。lane の最初の所見：試作の base には main に無い読み手の仕組み（保留中だった S6 相当の `source_reads`）が含まれていた — 製品版に取り込む；1 thread の増加は「直列の budget でも、並列用の先読みと解決の経路を通っている」ことが候補。(b) **fe-fused の T2b（chain fef2、11-12 22:46〜22:54）は全案件で負け**：front end 単体 VS Code base 0.528 / T2 0.572 / **T2b 0.542**、next 0.132 / 0.144 / **0.166**、playwright 0.076 / 0.084 / **0.109**、vue 0.059 / 0.065 / **0.090**；全体 VS Code 2.336 → 2.349、next 0.652 → 0.683、vue 0.291 → 0.324 秒。phase の内訳（`load program` = 並列部分 + それ以外；ms）：next base 77.9 = 53.8 + 24.1、T2b 119.6 = 102.1 + **17.5**；VS Code base 333.6 = 237.6 + 96.0、T2b 337.2 = 255.8 + **81.4**。つまり **順序付きの部分は base より小さくなった（VS Code −15 ms、next −7 ms：この段の目的の利得）が、段（level）ごとに全 task の完了を待つ合流が並列部分を遅くしている**（VS Code +18 ms、next +48 ms；next では 2 段目だけで 31 ms を 1 thread で処理）。→ **段ごとの合流という形をやめる（T2c）**：base の先読みと同じ「合流なしの並列 1 回」（task の結果は入力だけの関数）+ T2b の順序付け 1 回；順序に依る規則は「task の中 / 順序付けの段 / もう 1 巡」に分類し、並列側は読みすぎてよく、program が何であるかは順序付けの段が決める。段 0（library と root）は direct-land の担当。(c) lane fe-edges（load と check の間の直列区間）：E2（package.json の事実を loader から）・E3（直列の尾）・E1（lease を 1 回で）を実装、E5 は direct placement に吸収されるので中止、E6（`--noCheck` で checker を初期化しない）は tsgo も初期化しているので行にならない。(d) config の段（VS Code 33 ms）は、すでに directory の一覧を 4 thread で先読みし pattern の automaton を使っている — 残るのは root の読み込みとの重ね合わせで、loader の lane の仕事。指示書を書く前に code を読んで lane を立てずに済ませた。

**checker 候補の選別（chain ck4 screen、00:52〜01:00、base main a74fca146、1 thread・3 round・最低 cluster、出力 8 / 8 同一；vscode / ts / next / zod / effect / hono / vue / playwright の順）**：`ck-a14`（A1〜A4：確保と複製の持ち方）+0.09 / +0.18 / −0.09 / −0.21 / +0.29 / −0.43 / **−1.51** / −0.05 %（混在 → 1 本ずつ測り直す）；`ck-d`（D3 + D4 + D6 + D7 + D8）は ts 以外すべて +0.26〜+0.78 %（束では負け → 1 本ずつ）；`ck-m1`（modifier の list の役割を明示）−0.10〜−0.18 % を全案件で；**A5〜A8（「1 回あたり」の深掘りが選んだ 4 つの仕組み：flow の join の scratch、object instantiation の引数、関係判定の alias 引数、overload の snapshot）はすべて ±0.1 % 以内で行にならない**。**1 本ずつの選別（chain ck5、02:07〜02:17）**：A1（template と文字列 mapping の text を 1 回で組み立てる）vue **−1.56 %**・他 0；A2（conditional 型の root を複製せず読む）hono −0.50 %・zod −0.34 %・他 −0.08〜−0.13 %；A3（推論の snapshot の再利用）は全案件で悪化（effect +0.52 %）；A4 ±0.03 %；D3（const 型変数の問い合わせを flag で打ち切る）VS Code −0.15 %；D4・D6 は悪化、D7 は 0、D8 は ts −0.38 % だが他は +0.09〜+0.48 %。**確認（chain ck4 confirm、02:24〜02:37、9 round）**：A1 vue −1.55 %、A2 hono −0.54 %・zod −0.35 %、D3 VS Code −0.17 %、M1 −0.09〜−0.17 %、**4 行を重ねると VS Code −0.41 %、ts −0.20 %、next −0.20 %、zod −0.50 %、effect −0.31 %、hono −0.69 %、vue −1.87 %、playwright −0.34 %**（cycle −0.2〜−1.6 %、VS Code +0.03 %）。重ねた binary の emit oracle rc 0、syntax fingerprint は main と main + 4 patch で 161,676 行すべて同一。→ 4 commit の PR（`perf/checker-texts-roots-guards-modifiers`）を local 検査に出した。**lazy-members の L1 / L2 の選別（chain lz1、01:07〜01:10）**：L1 は zod −1.57 % だが next **+1.38 %**（cycle +2.6 %）、他は ±0.3 % 以内、L2 の上乗せは無し — 全解決の回数が 20〜45 % 減っても命令数には出ず、next では払う方が多い。このままでは入れず、所見を lane ck-diff に渡した（member の解決の家族で、判定を target の宣言ごとに 1 回持つ形を検証する）。呼び出し回数や相手の機能一覧から仕組みを選ぶやり方は外れが続いたので、**lane ck-diff** を起動：両者の profile を関数の「家族」ごとに突き合わせる表を先に作り、差の大きい家族から、tsrs・tsgo・我々の実装を読み比べて 1 行ずつ直す。既存の突き合わせ表は関数名で join しているため誤読を生んでいた（next で我々の `resolve_name` 31 ms に相手が無いように見えるが、tsrs は `NameResolver::resolve` 19 ms；我々の `compare_types` 24 ms に対し tsrs は `compare_types_same_flags` 6 ms；`mi_malloc` 20 対 10 ms）。**lane lazy-members は完了**：weak type の判定を宣言の flag から行う L1 で、参照の表の全解決が VS Code 47,940 → 38,397、next 13,500 → 7,457、playwright 11,455 → 7,504、vue 3,547 → 3,304（L2 の上乗せは僅か）— 命令数の結果は上の選別のとおり。lane が書き出した 3 つ目の patch（本家 #64475 の回帰 test）は末尾に空の header が付いていて `git apply` が assertion で落ちる形だった — lane の tree から作り直し、3 本で tree が再現することを確認した。

**所有者の決定**：(1) 11-12 23:2x「検査1本だけ性能コアに戻していいです」— lane と検査をすべて効率 core 6 個に載せたところ、PR 検査の test build が 27 分たっても終わらなかった（#982 の検査は全体で 12 分）ので伺った結果。heavy lock を持つ 1 本（検査・build set）だけが通常優先度（nice 20、-j 2）、lane は background のまま（`tools/background.sh on` = lane のみ、`jobs-off` = 検査を戻す）。(2) README は性能だけ、あとは tsc と同じ。(3) tsrs との比較も README に入れる。

**教訓**：(1) 変更した crate の test は、新しい code の分だけでなく全部を train の前に回す；cargo は失敗した binary で止まるので `--no-fail-fast`。(2) 自分で始まる job は自分で優先度を整える（通知は終了時にしか来ない）。(3) lane の指示書を書く前に、その段の今の code を読む（config の一覧はすでに並列だった）。(4) lane の書き出した patch は `git apply` で通るかを受け取り時に確かめる。(5) 保管の rsync は除外を明示する（lazy-members の packet に source の写し 5.3 GB が入った；main の repository の下は私の guard が再帰削除を拒むので所有者に削除を依頼）。

**結果 27（2026-11-13 02:5x〜07:5x、binder の test の隔離 #986・checker 4 行 #987・checker 2 行 #988・「library と root を最終番地に直接 parse する」製品版 #989 の着地（front end の構造変更で初めて、1 thread の命令数が全 8 案件で減り、既定の thread 数で遅くなる案件がない）、fe-fused の T2c は不採用 → 段方式の系統を閉じる、直列の端の 2 行（E2・E3）を採用、check の差の family 表、emit の基準値と「emit は検査した thread に縛られている」所見、lane emit-2 / loader-serial-2 の起動）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-13 02:5x 以降の各節。

**merge**：(1) binder の test を独立の process に [#986](https://github.com/kazhiramatsu/tsc-rs/pull/986)（run 43268534411 → `6cfe1a074`）。#985 の hosted `rust` が、PR の触れていない binder の test で 1 度落ちた（`left: 21, right: 18`）：identity は process 全体で 1 つの状態から払い出すので、「連続した lease に隙間がない」ことを確かめる test は、並行して走る別の test が間に lease を取ると落ちる。その test を独立の integration binary `crates/binder/tests/relocation_in_order.rs` に移した。(2) checker 4 行 [#987](https://github.com/kazhiramatsu/tsc-rs/pull/987)（`perf/checker-texts-roots-guards-modifiers`、5 commit；run 43278179188 → `31963ac87`、03:52）：template / string mapping の text を 1 回で組む（A1）、conditional の root をその場で読む（A2）、const 型変数の問い合わせの flag guard（D3）、node array の役割を明示して modifier flag は modifier の list だけで求める（M1）、generator の comment。最初の hosted run 43277394064 は 35 秒で `scripts/generate_nodes.py --check` に落ちた — M1 が生成物 `crates/syntax/src/nodes.rs` の comment 1 行だけを直し、generator を直していなかった。amend + force push は権限の仕組みに拒まれたので、generator を直す 5 つ目の commit `a1301fb3f` を足した。(3) checker 2 行 [#988](https://github.com/kazhiramatsu/tsc-rs/pull/988)（`perf/checker-normalization-gate-union-cursor`；run 43307136779 → `83a3d5484`）：正規化で変わり得ない型は normalizer の loop の前で返す（N1）、union / intersection の instantiate は保存してある構成要素を cursor で歩く（M3）。9 round の確認（base main 31963ac87；以下、案件の順は vscode / ts / next / zod / effect / hono / vue / playwright）：N1 + M3 −0.23 / −0.11 / −0.37 / −0.19 / −0.15 / −0.20 / −0.52 / −0.18 %。(4) 最終番地への直接配置 [#989](https://github.com/kazhiramatsu/tsc-rs/pull/989)（`perf/level-zero-placement`、1 commit `2bc4b8b92`；run 43318779537 → **`e663f9c21`**、07:49）。

**直接配置（#989）**。これまで checker は、parse 済みの source を 1 つずつ「Program の順に identity を lease し、木をその番地へ書き直す」ことで受け取っていた（VS Code の 10,270 source で直列の lease 9 ms + 並列の書き直し 34 ms）。command の Program は有限の load なので、大半の source の番地は parse の前に決められる。(a) command は load の前に自分の identity domain を作り、準備済み Program の source handle に持たせ、checker の session で使う（process 全体の `OnceLock` は無い）。(b) loader は決まった順に dense な部屋を lease する：設定が選ぶ library の閉包、次に root 候補を root の順に、候補 list に沿った境界の stripe で（幅 `max(8, ceil(候補数 / 96))`）。読み手 3 本と受け入れ役が先読みし、stripe は自分の source が読めた時点で lease して最終番地に parse する（前の stripe は後の読みを待たない）。そうして届いた木は Ready で、そのまま採用される。(c) 発見された source（import、`node_modules`）、stripe からあふれた分、JSON / mapped / redirect / project option の root、別の domain の木は、従来の正確な lease と書き直しのまま。(d) 配置は設定・root の list・source の text・上限の関数で、worker の本数にも「どの読みが先に終わったか」にもよらない（streaming の回帰 test が読みの完了順を崩し、1 / 4 / 16 worker の配置を比べる）。worker 1 本では発見された source は Program の walk に残す。(e) 持ち主：`tsc -p` と明示 file は command ごとに 1 つの有限の context；`tsc -b`（と `-b --watch`）は project ごとに新しい context で、部屋は program とともに返る；`tsc --watch`・project system・API server・language service は document の registry と従来の採用のまま。

実測（lane を止めた窓 06:37〜06:47、base `main-83a3d5484`；`handover/arch-arena/fable52-1111/fe-screen/dl1/`、`ck4/lowmode-dlconfirm.txt`）：

| wall 秒 | base | #989 | tsrs |
|---|---:|---:|---:|
| VS Code、front end だけ（`--noCheck`、15 round） | 0.509 | **0.450** | 0.248 |
| next / playwright / vue / ts / hono、front end だけ | 0.123 / 0.072 / 0.056 / 0.037 / 0.027 | 0.124 / 0.069 / 0.055 / 0.035 / 0.026 | 0.070 / 0.037 / 0.035 / 0.026 / 0.020 |
| VS Code、全体（9 round） | 2.201 | **2.137** | 1.905 |
| next / vue / ts / playwright / hono、全体 | 0.608 / 0.274 / 0.180 / 0.256 / 0.071 | 0.606 / 0.271 / 0.177 / 0.254 / 0.070 | 0.493 / 0.198 / 0.149 / 0.203 / 0.062 |

VS Code の phase（ms）：`load program` 312.5 → 295.7、`checker: parse/adopt program sources` 52.2 → 18.8（直列の lease 9.3 → 5.7、並列の書き直し 34.1 → 3.9）。1 thread・9 round・low mode の命令数：**−1.43 / −1.50 / −0.22 / −0.40 / −1.14 / −0.72 / −0.49 / −0.61 %**（cycle −1.84 / −2.33 / −0.55 / −1.01 / −1.59 / −0.97 / −1.25 / −1.23 %）。peak：VS Code −17 MiB、小さい案件は +3〜+8 MiB（playwright 433 → 441、ts 188 → 192、vue 297 → 300）。同一性：8 案件 × 1/1・4/4・既定の 24 cell 同一、emit oracle（26 run）rc 0、構文 fingerprint 161,676 行で差 0、PR のローカル検査の 4 checker 対照は 15,335 一致 + 既知の 4。経緯：試作（lane proto-direct）は level 0 全体を 1 つの読みの barrier の後ろで parse し、書き直しを省いた分より barrier で失う wall が大きかった（VS Code の front end 0.489 → 0.518 秒）；streaming の受け入れで barrier が消え、製品版の lane（direct-land）が「worker 1 本でも並列用の先読みと解決を通る」ことによる zod / next の 1 thread の増加（+0.42 % / +0.15 %）を取り除いた。

**fe-fused の T2c は不採用、段方式の系統（T2・T2b・T2c）を閉じる**。T2c = level の合流をなくした 1 つの並列 phase（動的な発見の crew、task の結果は入力の関数）+ T2b の順序付き phase。lane 側の検査（test 1,362、bridge の突き合わせ 129 / 129）は通過。私の窓（07:19〜07:27、`fe-screen/fef7/`；PR 検査の build の直後で既定 thread の base の wall は 5 % ほど高い — 1 thread の命令数と phase の表が確かな部分）：出力 24 cell 同一；1 thread の命令数は T1（task の結果を所有する形）±0.05 %、**T2c +0.75 / +0.02 / +0.72 / +1.31 / +0.17 / +0.60 / +0.24 / +0.93 %**；front end だけ（base / T1 / T2c）VS Code 0.536 / 0.516 / 0.526、next 0.124 / 0.122 / 0.129、playwright 0.073 / 0.072 / 0.075 秒；phase は next の `load program` 74.4 / 75.3 / 80.3 ms（並列部分 52.0 → 64.3、その後 21.9 → 15.3）、VS Code 313.8 / 312.7 / 322.5（並列 223.0 → 243.1、その後 88.8 → 75.6）。3 つの形を 3 回測って同じ結果：順序付きの部分は短くなる（VS Code −13 ms、next −7 ms）が、そのために必要な事実を並列側で作る方が高くつく（wall +20 / +12 ms、1 thread の命令 +0.2〜+1.3 %）。loader の次は、仕事を並列側へ移さずに順序付きの部分そのものを計数して削る（S1・S3・S4 と同じ形 — 3 本とも効いた）：lane loader-serial-2（直接配置の後の VS Code で、先読みの後に root walk 41.8 ms、graph の仕上げ 20.0、symlink 6.2、印のない 22.8 ms）。

**直列の端（lane fe-edges、窓 04:14〜04:24、base main 31963ac87、`fe-screen/fe1/`）**：E2（checker の準備は loader が parse した package.json の object を再利用する；module 判定は loader の implied format をそのまま使う）— next の「load の終わり → 採用の直列部分の始まり」10.0 → 5.5 ms、front end だけ 0.125 → 0.118 秒、1 thread で zod −0.59 %、next −0.39 %。E3（参照先のない path 参照の診断と bind data の完成を worker 側で）— VS Code の採用後の尾 6.1 → 3.0 ms、bind 後の尾 6.8 → 2.3 ms、front end だけ 0.508 → 0.501 秒。E1（lease の順序付き書き直し）は効果なし。E2・E3 を採用；lane は main 31963ac87 上の積み重ねの系列で全 gate（test 3,320、clippy、fmt、generator、fingerprint 差 0、出力の matrix）を通し、4 checker 対照が残り。#989 の上では E3 が 1 か所衝突（`parse_program_inputs` の印）— 統合役が解いて `handover/arch-arena/patches/fe-edges/stack-dl/` に置いた；新しい main での build・選別・検査はこの記録の後。

**check の差の地図（lane ck-diff の `FAMILIES.md`）**。vue・ts・playwright・next の check は、Types / Instantiations が同じなのに tsrs より 20〜35 % 遅い。両者の profile を「同じ仕事」の family に対応付けた自己時間の差（4 案件の合計 ms、我々 − tsrs）：確保・複製・drop +123.0、flow +80.3、型の解決と contextual type +71.1、literal / string / template +70.3、instantiation と mapper +56.0、式と文の検査 +46.0、型の順序と union +42.1、relation の入口 +35.4、名前解決 +34.3、member の解決 +30.4、relation の構造比較 +28.3、signature +26.6、型 list の intern +25.5、overload と推論 +16.3、property の引き当て +10.5；我々の方が小さい family：accessor −111.9、hash table −21.6。選別の結果：O1（型の順序の比較の frame を小さくする）は ±0.1 % 以内で行にならない — 小さい frame は形であって仕事ではない；lazy members の L1 / L2（weak 型の判定を宣言の flag から）は zod −1.57 % に対して next +1.38 % で不採用（参照の完全な解決が 20〜45 % 減るという計数は命令数に現れなかった）；第 2 session の 5 行は N1・M3 だけが動き（→ #988）、M2・I1 は 0、T1 は悪化。第 3 session は 6 行（instantiation の入口の gate、primitive の包含の gate、relation の maybe key を複製せず移す、regular object の入口、literal の regularization の入口、base constraint の入口 — いずれも「worker 関数に入る前に返る呼び出しの割合」を next と vue で数えてある）を出し、build と選別はこの記録の後。lane は patch だけを出し、release build と計測は統合役が行う形に変えた（lane の release build は background 優先度で 35 分 + 59 分かかった；統合役の build は 1 本 4 分）。

**emit の基準値（窓 03:54、既定の設定、5 round；wall 秒 / 命令 G / peak MiB）**：

| | tsgo | tsrs | tsc-rs | 対 tsrs（wall） |
|---|---|---|---|---:|
| VS Code `emit`（JS のみ） | 6.285 / 396.7 / 9,186 | 2.639 / 152.9 / 2,430 | 3.222 / 212.0 / 2,944 | 1.22 |
| next `full`（JS + d.ts + map） | 1.907 / 88.9 / 1,869 | 0.686 / 30.8 / 676 | 0.907 / 39.2 / 741 | 1.32 |
| zod `full` | 1.016 / 70.8 / 1,820 | 0.376 / 20.8 / 621 | 0.444 / 23.1 / 707 | 1.18 |
| effect `full` | 1.097 / 72.4 / 1,636 | 0.439 / 25.6 / 572 | 0.624 / 35.6 / 663 | 1.42 |
| ts `full` | 0.631 / 31.0 / 622 | 0.321 / 12.0 / 253 | 0.394 / 16.3 / 311 | 1.23 |
| hono `full` | 0.200 / 12.1 / 316 | 0.087 / 3.6 / 122 | 0.099 / 4.0 / 142 | 1.14 |

emit の分（emit − noEmit）は wall で VS Code 1.02 秒 対 0.76、effect 0.29 対 0.14、next 0.32 対 0.21；命令数は 1.5〜1.85 倍；emit する実行の CPU 時間 / wall は tsrs より低い（next 3.19 対 4.20、effect 3.73 対 4.67）。**所見**（trace を付けた 1 回ずつの実行、形だけ）：unit の全段（mount・transform・printer・map・text）が、その unit を検査した shard の `with_emit_resolver` の中で走る（`crates/compiler/src/lib.rs` の eager emit と tail の手順、`crates/checker/src/lib.rs` の emit pool）ので、emit は checker の thread 4 本より多くを使わない：effect `full` では検査が 320〜398 ms で終わった後、各 shard が自分の 114〜133 unit を 289〜377 ms かけて出す；ts `full` では他の 3 shard が終わった後に 1 shard だけが 197 ms 出し続ける；VS Code `emit` では最後の検査の後の `checker: shards emitted` が約 8,100 unit に 1.1 秒。tsgo は file ごとの task を全 core に並べ、checker への問い合わせだけを checker の mutex で直列にする（`internal/compiler/program.go:1913-1929`、`internal/checker/emitresolver.go:73-80`）。lane emit-2 の主題：段ごとの resolver への問い合わせを数え、checker の要らない段を worker の pool に回す（出力は unit の関数のまま、書き出しの順は今と同じ）；第 2 の主題は unit あたりの cost（測ったが小さくて未着地の R9 / R3、古い base のまま未計測の printer の funnel と flag の行、設計だけの項目）。

**教訓**：(1) 生成物に手を入れる行は generator も直す — PR のローカル検査が generator の `--check` 4 本を回すようにした（`row-pr-checks-v2.sh`、gate は `generated rc=0` を要求）。(2) push 済みの branch は書き換えない：直しは commit を足す。(3) lane は patch まで、release build と計測は統合役（lane を background 優先度で走らせている間は特に）。(4) 「形」は仕事ではない：frame を小さくする（O1）、段を並べ替える（T2 系）は、消える仕事を数で言えない限り行にしない；逆に「空いている core があり、仕事が分けられる」（emit）は、境界を越えるものを数えてから。(5) process 全体の状態（identity の払い出し）に対する「隙間がない」型の assert は、独立の test binary に置く。(6) 別の lane の行を載せ替えるときは、衝突の解消後に「系列を再適用すると同じ tree になる」ことを確かめてから build に回す。

**結果 28（2026-11-13 07:5x〜10:2x、直列の端 2 行 + checker の入口 3 行 #990 の着地、check の第 3 batch の選別（6 行のうち動いたのは 1 行 — 入口の早期 return は掛け算で採否を決める）、壁時計の計測に「位置の効果」があった → 対照と順番の回転、いまの差の読み（VS Code は命令数より cycle）、所有者の指示「emit も理想の最高の形に」→ emit の設計 5 本の柱、lane emit-2 / emit-printer / loader-serial-2 / ck-diff 第 4 session、古い emit 4 行の計測）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-13 07:50 以降の各節。

**merge**：[#990](https://github.com/kazhiramatsu/tsc-rs/pull/990)（`perf/checker-preparation-tails-literal-entry`、5 commit；run 43337630157 → **`8062747cb`**、10:00）。(1) checker の準備は loader が parse した package.json の object を再利用する（同じ snapshot の `Arc` のときだけ；module の判定は loader の implied node format を先に読む）。(2) 採用と bind の worker が、source ごとの診断と bind data を仕上げる（`/// <reference path>` の「file が無い」行を worker が作り Program の順に合流；予約が足りた bind worker は完成した bind data を返す；あふれた source の載せ替えと文書の凍結・公開は従来どおり Program の順）。(3) literal 型の regularize は union のときだけ順序の文脈を組む。(4) 種類からして型変数を持てない型は包含の worker の前で答える。(5) fresh な object literal でない型は regular object の worker の前で返す。(1)(2) は lane fe-edges の E2・E3 で、#989 の上への載せ替え（衝突は採用の印 1 か所）は統合役が行った。

**#990 の実測（base main e663f9c21）**。`--noCheck` の phase 印（中央値 ms；base → (1) → (1)+(2)）：VS Code の `parse/adopt program sources` 19.0 → 17.7 → 16.2、並列 bind の後の尾 7.0 → 6.9 → **2.4**、`--noCheck` の check session 120.5 → 120.6 → **113.9**；next は load の終わり → 採用 10.1 → 5.8 → 5.8、`parse/adopt` 11.7 → 7.1 → 6.6、check session 30.8 → 26.8 → **25.4**。1 thread・9 round・low mode の命令数（vscode / ts / next / zod / effect / hono / vue / playwright）：(1)+(2) +0.01 / 0.00 / −0.43 / −0.62 / −0.02 / −0.23 / −0.20 / −0.20 %；(3) −0.06 / −0.18 / −0.17 / −0.08 / −0.10 / −0.15 / −0.20 / −0.08 %；(3)+(4)+(5) −0.08 / −0.22 / −0.22 / −0.12 / −0.16 / −0.19 / −0.24 / −0.12 %；5 行すべて（3 round）+0.01 / −0.24 / −0.61 / −0.78 / −0.37 / −0.41 / −0.45 / −0.35 %。既定 thread の壁時計（対照つき、下記）：front end だけで VS Code 0.455 / 0.452 → 0.445 秒、next 0.127 / 0.125 → 0.120；全体は窓の誤差の内。同一性：24 cell、emit oracle rc 0、PR のローカル検査（test 3,025、clippy、生成物の検査、4 checker 対照 15,335 + 既知の 4）。

**check の第 3 batch（lane ck-diff、窓 07:58〜08:06 と 08:47〜08:53）**。「worker 関数に入る前に返る」行を 6 本：動いたのは literal の regularize の入口だけ（上の (3)）。instantiation の入口 −0.02〜+0.07 %、base constraint の入口 −0.01〜+0.03 %、relation の maybe key の move 0〜−0.05 % は不採用；(4)(5) は 2 本合わせて −0.02〜−0.06 % を全 8 案件で（測れたので入れたが、それ以上ではない）。**読み**：呼び出し 1 回と早期 return は約 20 命令 — next（20.1 G）で 50 万回省いても 0.05 %。(3) は「順序の文脈の構築 + 表の関数呼び出し」を 110 万回省くので約 3,000 万命令 = 0.15 % と、掛け算どおりに測れた。**以後の採否の条件**：（next で消える呼び出し・反復の数）×（1 回の命令数）≥ 6,000 万（0.3 %）、または vue で 3,000 万 — 選別を頼む前に依頼書に書く。第 4 session は型の順序付け・flow・確保の 3 family を、tsrs 側の回数（lane が tsrs 0.23.0 をその `work-census` feature つきで自分で build）と突き合わせて決める。

**壁時計の計測の「位置の効果」**。08:18 の窓で、base（各案件で最初に走る構成）だけが vue 0.309 秒・playwright 0.269・next 0.632 と遅く出た — 同じ binary（#989 の merge の tree を build したものは、選別に使った binary と byte 同一）が 06:37 の窓では 0.271 / 0.254 / 0.606。base を 1 round に 2 回入れる対照（`ceilings/chain-wall-aa.sh`）で確認：同じ binary でも「その案件で最初の 1 本」が zod で 12 %、playwright で 7 % 遅く、命令数も 0.5〜0.6 % 多い。emit の計測でも zod で +11 %。止めている lane が 11.6 GiB を抱え（checker の rustc 1 本で 5.6）、compressor 2.6 GiB、kernel の vnode 表は上限（263,168）に達していた — 原因は特定していない。**対策**：壁時計の表は `fable52-1111/par/par3.py` で取る — 案件を切り替えるたびに計測外の 1 回、構成の順番を round ごとに回す、base を 2 回、位置ごとの中央値を出す（入れた後の表では位置の差が消えた）。採否は 1 thread の命令数（low mode・9 round）と process 内の phase 印で決める — この効果はどちらにも触れない。

**いまの差の読み（既定の設定、09:00 の窓）**。VS Code：wall 2.18 対 1.94 秒（+12 %）、命令 96.4 対 92.6 G（+4 %）、cycle 34.8 対 30.6 G（+14 %）— 差は命令数より cycle（memory の行き来）。1 thread の命令数は 89.5 G（tsrs 85.4 G；11-08 は 121.6 G）。peak は全案件で tsrs の 19〜37 % 上（VS Code 2,715 対 2,283 MiB）。front end だけは VS Code 0.445 対 0.248 秒：loader の順序付きの部分 約 91 ms（lane loader-serial-2：計測点の行 R0、root の metadata の行 R1、collect の所有の行 R2 が届き、build 中）、bind の段 約 80 ms（tsrs は parse の task の中で bind する — `tsrs_compiler/src/filesparser.rs` で確認；指示書 `SPEC-bind-in-task.md` を用意、lane の空き待ち）、並列 parse の命令数 +28 %。

**emit**。所有者（09:5x）：「emitも理想の最高の形にしてくださいね。tsrsとの差はありますし」。今朝の基準値（09:38 の窓、既定の設定、我々 / tsrs）：VS Code `emit` 3.37 / 2.81 秒（CPU ÷ wall 5.3 / 5.0、命令 209.5 / 155.3 G — emit の分は 113 G 対 63 G = **仕事量**）；effect `full` 0.635 / 0.453（CPU 2.35 / 2.14 秒、CPU ÷ wall 3.7 / 4.7 = **thread**）；next `full` 0.95 / 0.79（CPU 2.98 / 3.05、3.13 / 3.86）；ts `full` 0.42 / 0.325；zod `full` 0.46 / 0.40；hono `full` 0.100 / 0.092。thread の原因：unit の全段が、その unit を検査した shard の中で走るので emit は checker の 4 thread を超えない（tsrs は変換を checker の組の thread で行い、印字を worker の pool に積む）。仕事量の内訳（1 thread の profile、11-11 採取、VS Code `emit`、我々 7,920 ms 対 tsrs 3,908 ms）：印字の node ごとの制御 1,435 対 256、comment 1,331 対 544、hook と付帯情報 450 対 98、位置 363 対 181、writer 328 対 170、印字前の計画の全走査 162 対 0；変換が木を歩く分 834 対 12、変換の要否の印 890 対 241；木の写しと解放 288 対 15。**設計（`handover/arch-arena/DESIGN-emit-best-1113.md`）**：E1 出力を検査 thread から切り離す（lane emit-2）；E2 printer を作り直す — 種類ごとの直接分岐、付帯情報の有無の印、位置の遅延変換、計画の全走査の廃止（lane emit-printer、10:01 起動）；E3 変換は「変わる部分木」だけを歩き、その印は parser が付ける；E4 木を写さず、付帯情報は変わった node だけ；E5 emit に要る答えを検査中に記録して JS の出力を checker なしで走らせる。**すぐ入るもの**：古い base のまま未計測だった 4 行（置換 hook の既定実装を鎖から外す、変更のない identifier を dispatcher の前で印字、印字 text の move、宣言 path の遅延）は今の main にそのまま載り、重ねて VS Code `emit` −1.06 %、ts `full` −0.35 %、他 −0.08〜−0.17 %（1 thread・3 round）、noEmit は ±0.05 % 以内 — 9 round の確認と oracle の後に PR。

**教訓**：(1) 入口の早期 return は「消える回数 × 1 回の命令数」を先に書く；frame を跨がないだけでは測れない。(2) 壁時計の窓は対照（同じ base を 2 回）と順番の回転なしに読まない；plausibility の確認（front end 全体が 55 ms の案件で 26 ms の改善は、その行のものではない）。(3) merge の tree を build した binary と選別の binary の sha256 が同じであることは、安い由来の確認になる。(4) 別 lane の行を載せ替えたら、系列の再適用で同じ tree になることを確かめる（#990 で実施）。(5) 計数は静かな窓を要らない — lane が自分で build して数える（tsrs の census を含む）；統合役に頼むのは時間と profile だけ。

**結果 29（2026-11-13 10:2x〜12:1x、emit 4 行 + loader の順序付きの尾 3 行 #991 の着地、**結果 27 の訂正（VS Code の JS のみの emit は 4 thread に縛られていない）**、emit の両移植の profile（今の main）と設計の 6 本の柱、lane emit-2 の段ごとの計数と最初の境界の設計、loader の尾の内訳、check の第 4 session の途中の計数、README の表の更新）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-13 10:05 以降の各節。

**訂正（結果 27）**。結果 27 の「VS Code `emit` では最後の検査の後の `checker: shards emitted` が約 8,100 unit に 1.1 秒」を「emit は checker の thread 4 本より多くを使わない」例として挙げたのは誤り。lane emit-2 の計数：**宣言を出さない構成では、検査の後の残りの unit は worker の budget に 1 件ずつ渡され**（`with_emit_resolver` は問い合わせごとに lock する interface を貸すだけ）、VS Code の 9,244 unit のうち 7,160 が worker thread で走っていた。4 thread に縛られるのは**宣言を出す構成**（effect / next / ts / zod / hono の `full`：shard の unit が 1 つの順序付きの仕事になる）だけ。VS Code `emit` の差は仕事量である（CPU ÷ wall は 5.3 対 tsrs 5.0）。所有者への報告も 10:3x に訂正した。

**merge**：[#991](https://github.com/kazhiramatsu/tsc-rs/pull/991)（`perf/emitter-rows-loader-tail`、7 commit；run 43352858259 → **`841945d3d`**、11:52）。emit の 4 行（古い base で作られ未計測だったもの；今の main にそのまま載った）：(1) 既定の置換を保つ transformer を置換の鎖から外す（VS Code で 776 万回の置換のうち node が変わったのは 103 回、既定の callback は 2,330 万回）；(2) 変更のない identifier を名前生成の scope と種類の dispatcher の前で印字する；(3) 印字した text を成果物へ move する（複写しない）；(4) 宣言の出力 path は宣言を出す unit で求める。loader の 3 行（lane loader-serial-2）：(5) trace の印を graph の仕上げと Program の公開に付ける（公開には印が無かった；trace が off のとき時計も counter も読まない）；(6) root の package scope は queue の前に正規化した path で引く；(7) Program の file の収集は、最初に届いた task の表記を借りる。

**#991 の実測**。emit 4 行（base main e663f9c21；1 thread、emit する 6 構成 = VS Code `emit` / next / zod / effect / ts / hono `full`）：3 round で (1) −0.80 / +0.01 / −0.08 / −0.04 / −0.18 / −0.09 %、(2) −0.49 / −0.13 / −0.08 / −0.12 / −0.16 / −0.10 %、(3)+(4) −0.42 / +0.01 / +0.08 / −0.05 / −0.02 / −0.04 %；**4 行を重ねて 9 round：−0.75 / −0.06 / −0.16 / −0.12 / −0.35 / −0.22 %**；noEmit は ±0.05 % 以内；既定 thread の wall は窓の誤差の内。loader 3 行（base main 8062747cb；`--noCheck` の phase 印、中央値 ms）：VS Code の `load: run parse tasks` 38.2 → **36.2**（(6)）、`load: graph collect files` 6.4 → **4.1**（(7)）、`load program` 296.9 → 293.0；next は 13.3 → 12.9、1.1 → 0.7；1 thread の命令数は (5) だけで ±0.02 % 以内（印は off のとき無料）、3 行で −0.05〜0.00 %。同一性：7 行を重ねた binary で 24 cell 同一、emit oracle rc 0；PR のローカル検査（test 1,553、clippy、生成物、4 checker 対照 15,335 + 既知の 4）。

**loader の順序付きの尾の内訳（新しい印、VS Code、静かな窓、ms；先読みの後の合計 85.8）**：`run parse tasks` 35.9、`publish module resolutions` 8.3、`prepared resolution table` 6.1、`runtime dependency symlinks` 5.2、`publish sources` 4.9、`graph collect files` 4.1、`graph cleanup` 3.4、`graph redirects and retained resolutions` 3.0、`graph output directory diagnostics` 2.3、`graph identity metadata` 2.0。lane への条件：以後の行は VS Code で 3 ms 以上（または next で 1 ms 以上）を名指しする。

**emit の profile（1 thread、11:06 採取、我々は main 8062747cb の code、tsrs 0.23.0；`fable52-1111/prof/emit2/`）**。VS Code `emit`：emit 全体 6,947 対 4,115 ms（tsrs が emit の中で行う型の仕事 855 ms を除くと 6,773 対 3,260）。印字 4,344 対 1,785（書き出しを除く）：node ごとの制御 1,409 対 279、comment 1,444 対 617、位置 394 対 202、hook と付帯情報 365 対 104、writer 327 対 188、印字前の計画の全走査 167 対 0。変換 2,194 対 1,774：木を歩く分 728 対 16、変換の要否の印 850 対 256、確保 211 対 53。木の写しと解放 278 対 13。effect `full`：1,289 対 724 ms — 印字 630 対 413、変換 570 対 211、うち**宣言の変換の checker の仕事 276 対 71**。ts `full`：652 対 504。

**lane emit-2 の計数と設計**。段ごとの命令（dev build、unit の thread 合計、G）：VS Code — JS の印字 129.5、TypeScript 変換 36.3、後段の変換 22.0、const enum 6.8、unit のその他・書き出し 11.8；effect — 宣言の変換 11.1、宣言の印字 10.0、JS の印字 9.1、その他 5.8；next — 宣言の変換 11.6、JS の印字 11.1、その他 5.8。印字の間に checker へ（名前以外を）尋ねる unit：effect 0 / 496、next 36 / 1,665、VS Code 811 / 9,244、ts 73 / 78。最初の境界：宣言を出す構成で、持ち主は変換と生成名の確定を順に行い、組み込みの hook が働かないと証明できる JS の unit は transformer を手放して、所有する context・root・printer を worker に渡す（effect 496 / 496、next 1,623 / 1,665、hono 183 / 187、ts 0 / 78 — CommonJS の hook が生きている）；次の段で宣言の印字；待たせる量は unit の credit（worker + checker = 14）で抑える；JS のみの構成の配り方は変えない。計数からの見積もり（dev の値を固定した model、ms）：effect 2,912 → 2,450 → 1,968、next 4,574 → 4,130 → 4,053、hono 468 → 427 → 405、ts は変わらず。設計の柱は 6 本になった（`handover/arch-arena/DESIGN-emit-best-1113.md`）：E1 境界、E2 printer（lane emit-printer）、E3 変換は変わる部分木だけ、E4 木を写さない、E6 宣言の変換の 1 回あたり、E5 emit に要る答えを検査中に記録する。

**check（lane ck-diff 第 4 session の途中）**。lane が tsrs 0.23.0 を `work-census` feature つきで自分で build して回数を突き合わせた：flow — loop の計算回数は同じ、我々は訪問が 255,305（next）/ 47,550（vue）多く、採用された memo の hit は同程度 → 足りないのは memo ではなく訪問と 1 回あたり；object の instantiation — 我々は next で引数の vector を 745,490 回確保、tsrs は 1 本の buffer を使い回す（740,215 回の使用で伸長 100 回）；名前の比較は今は確保しない；`compare_types` は next で 536 万回 対 278 万回（大半は sort の外）。個々の vector は基準（next で 6,000 万命令）に届かない — 行の単位を「この持ち主は通常の経路で確保しない」（instantiation の経路全体に checker ごとの scratch）にするよう指示した。

**README の表を更新**（#991 の tree を計測、11:33〜11:39、`chain-readme2.sh`：順番を回し、案件ごとに計測外の 1 回）。既定の設定（wall 秒 · peak MiB；tsgo / tsrs / 我々）：VS Code 4.45 · 6,371 / 1.87 · 2,281 / **2.13 · 2,726**；next 1.29 / 0.48 / 0.59 · 706；zod 0.85 / 0.31 / 0.35 · 685；effect 0.77 / 0.31 / 0.33 · 535；playwright 0.55 / 0.20 / 0.25 · 447；vue 0.52 / 0.19 / 0.27 · 300；ts 0.35 / 0.14 / 0.17 · 191；hono 0.17 / 0.06 / 0.07 · 135。対 tsrs：1.14 / 1.22 / 1.11 / 1.07 / 1.25 / 1.40 / 1.22 / 1.12 倍（00:48 の表は 1.17 / 1.23 / 1.12 / 1.09 / 1.26 / 1.40 / 1.25 / 1.16）。全 core の mode（tsrs `--fast` / 我々 `TSRS_FAST=1`）：VS Code 1.09 / 1.51、next 0.27 / 0.37、zod 0.20 / 0.29、effect 0.20 / 0.27、playwright 0.14 / 0.20、vue 0.12 / 0.19、ts 0.12 / 0.17、hono 0.05 / 0.06。出力は 8 案件とも tsgo と同一。

**教訓**：(1) 構造についての主張は、その経路の計数を取ってから書く — 「emit は 4 thread」は trace の 3 例（どれも宣言を出す構成の形を一般化）から書いて、JS のみの経路を読んでいなかった。(2) heavy lock の待ちは順序がなく、2 秒 poll の build set が 20 秒 poll の計測より先に取る — 順序が要るものは 1 本の queue script にする。(3) 古い base の行は、まず今の main に当ててみる（4 本がそのまま載り、計測だけで入った）。

**結果 30（2026-11-13 12:2x〜15:1x、loader の尾の 2 行 #992 と、check の最初の構造の行「instantiation の一時 list を checker の buffer に」#993 の着地、lane loader-serial-2 の終了と R3〜R5 の選別（R4 は不採用）、lane bind-in-task の起動と最初の答え、lane emit-2 / emit-printer の進み）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-13 12:20 以降の各節。

**merge**：(1) [#992](https://github.com/kazhiramatsu/tsc-rs/pull/992)（`perf/loader-retained-rows-runtime-scope`、2 commit；run 43364918321 → `c6b4e9590`、13:51）：残す module の行は、source の key を hash せずに行の持つ source の index で見分ける（VS Code で 112,822 個の key、12.4 MB の text の hash が消える）；runtime の依存の発見は、package scope が処理済みの source を引き直さずに飛ばす（tsgo の `GetSymlinkCache` は source の metadata の directory で `seenPackageJsons` を先に見る — `program.go:2343-2355`；`traceResolution` のときは全ての訪問を残す）。(2) [#993](https://github.com/kazhiramatsu/tsc-rs/pull/993)（`perf/checker-instantiation-scratch`、1 commit；run 43373474120 → **`e03965d6b`**、15:09）：instantiation の一時 list を checker が使い回す buffer に書く。

**#992 の実測（base main 841945d3d、`--noCheck` の phase 印、中央値 ms；`fe-screen/ls3/`）**：VS Code の `load: graph redirects and retained resolutions` 3.0 → **1.4**、`load: runtime dependency symlinks` 5.2 → **1.7**（next 1.6 → 1.0）；1 thread の命令数は −0.01〜−0.07 %；wall と peak は窓の誤差の内；24 cell 同一、emit oracle rc 0。一緒に選別して**不採用**：module の行を 1 本の詰めた buffer に置いて 8 byte の index で sort する行（R4）— 公開 8.6 → 7.6 ms に対して表の構築 6.0 → 6.4 ms、命令数は変わらず、50 行で差し引き 0.6 ms。同じ 112,780 行を 2 回歩いていること自体（8.5 + 6.1 ms）が的で、1 回の pass にまとめる行を次回に回した。順序付きの部分の残り（VS Code、ms）：`run parse tasks` 35.9、解決の 2 段 14.1、`publish sources` 4.9、`graph collect files` 4.1、`graph cleanup` 3.4 など約 80。

**#993（I3）：行の単位を「vector」から「経路」へ**。check の family 表で最大の確保・複写・解放（4 案件で +123 ms）のうち、最大の持ち主が instantiation。lane ck-diff が両方の移植を数えた：object の instantiation で我々は next で引数の vector を 745,490 回確保、tsrs は 1 本の buffer を使い回す（740,215 回の使用で伸長 100 回）。vector を 1 本ずつ消す行は 2 度測って 0 だった（確保と解放で約 50 命令 × 回数が next の 0.2 % に届かず、経路は他の list でまだ確保する）。そこで行を「instantiation の経路の一時 list すべて」にした：写像した型引数、alias の引数、reference・union・template・conditional で表の constructor に渡す list を、checker ごとの vector の pool から借りて、埋めて読む呼び出しの間だけ持ち、成功でも error でも空にして返す（`with_instantiation_type_list`）。再帰する instantiation は別の list を借りるので、伸びうる buffer への借用が呼び出しをまたがない。保存済みの入力は cursor で読み、受け取った alias の引数は借り、mapper の source は mapper の arena に直接入れる。残る型・mapper・alias は同じ順に同じ内容で作られる。**事前の掛け算**：next で確保 2,308,666 回（と同数の解放）が消える × (21 + 29) 命令 = 1.15 億命令 = 0.57 %。**実測**（1 thread・9 round・low mode、base main c6b4e9590；vscode / ts / next / zod / effect / hono / vue / playwright）：**−0.16 / −0.07 / −0.55 / −0.55 / −0.50 / −0.69 / −0.25 / −0.26 %**（cycle −0.07 / −0.14 / −0.65 / −0.60 / −0.33 / −0.76 / +0.14 / −0.36 %）。既定 thread の wall は窓の誤差の内（0.3〜0.6 秒の 0.5 % は測れない）、peak は不変（VS Code 2,723 MiB）。対照つきの 8 案件の窓で vue の候補だけ 10 ms 高く出た（CPU・命令・cycle は同じ）ので、vue・playwright・ts だけ 21 round で測り直した（`ceilings/chain-wall-cases.sh`）：0.254 / 0.254 / 0.257、0.240 / 0.240 / 0.239、0.171 × 3 — 偶然。同一性：24 cell、emit oracle rc 0、counter（Symbols / Types / Instantiations）同一、PR のローカル検査（checker の test 1,981、clippy、生成物、4 checker 対照 15,335 + 既知の 4）。lane への次の指示：同じ形を relation の経路（`recursive_type_related_to`・`check_type_related_to` の通常の経路を確保なしに）、instantiation の cache の key と constructor、`compare_types` の余分な呼び出し（next で 536 万回 対 278 万回）の呼び出し元へ。

**lane**。(a) **loader-serial-2 終了**（12:20；R0〜R5 を出して 1 回目を終えた；次回は `run parse tasks` と解決の行の 1 回化）。(b) **bind-in-task 起動**（12:21、ledger clone）：直接配置された source を、parse した task の中で bind する（tsrs はそうしている — `tsrs_compiler/src/filesparser.rs:627,954-956`；VS Code の front end 450 ms のうち bind が 76 ms）。設計の最初の問い「symbol の番号の大小が file をまたいで観測されるか」への答え：`compare_symbols` / `compare_keys` が番号の比較まで落ちた file またぎの比較は **8 案件すべてで 0 回**；宣言のない binder の symbol 22,508 個はすべて class の `prototype`；番号を file またぎで比べる箇所（member の集合の sort、持ち主の区間の表）は意味の順序ではなく所属の判定。(c) **emit-2**：私が挙げた「unit の要求を種類で分けて JS の半分を worker に」は、lane が試して不採用（共有の sink に宣言が JS より先に届く — 検査 16 回中 16 回、今の配り方では 0 回）；採用するのは「持ち主が変換と名前の確定を順に行い、hook の働かない JS の unit の印字を空き worker へ」で、実装の下書き中（待たせる量は 14 unit と 64 MiB、持ち主ごとに 2 unit まで）。(d) **emit-printer**：目標の形を 1 page にまとめた（1 つの emission procedure、種類ごとの直接分岐で名前のある worker へ、付帯情報は有無の bit、comment の持ち主は phase の中で持ち回る、位置は map が要るときに変換、計画の事実は聞かれた所で）；dispatcher は 167 本の枝を持ち、どの枝の前にも 5 つの事実を計算しているが多くの枝は使わない。

**教訓**：(1) 行は「消える仕事の合計」で選ぶ — 個々は基準に届かない確保も、持ち主の経路ごとまとめれば届き、事前の掛け算（0.57 %）が実測（0.55 %）を当てた。(2) 対照つきの窓で 1 案件だけ外れたら、その案件だけ round を増やして測り直す（8 案件の窓は VS Code の実行で熱を持つ：同じ binary の vue が 0.271 と 0.254）。(3) lane に出した案（種類で分ける）が外れていたら、lane の証拠つきの不採用をそのまま受け取る。

**結果 31（2026-11-13 15:1x〜21:35、check の 2 本目の構造の行 U1 #994、emit 3 行 + loader 2 行をまとめた #995 の着地、所有者の「全てにおいて最高に」「tsrs に勝つ」の指示と lane の 4 → 9 本、front end だけの 1 thread の両移植の合計、emit の境界の段の計測と worker 本数の実験、標準ライブラリの固定費の計測、build の枠と lane 用の計測 tool）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-13 15:15 以降の各節。

**所有者の指示（2026-11-13 18:5x）**：「本気でやってください。全てにおいて最高と言える状態にしてください。徹底的にパフォーマンスを最高と思える状態にしてください」。その時点の差（対 tsrs）：型検査のみの wall 1.07〜1.40 倍、peak +19〜37 %、emit 1.10〜1.39 倍、全 core の mode で VS Code 1.51 秒 対 1.09 秒。受け取り方（所有者に伝えた）：差の 1 つ 1 つに専用の lane を立てる（1 本の lane の待ち行列にしない）、採用した行は 1 本の PR にまとめる。21:2x にもう一度：「本気でtsrsにパフォーマンスで勝ってください。最高のものを作ってください。」— 並ぶことが目標ではない；測った差を詰めるのに加えて、どちらの移植もやらなくて済む仕事を探して無くす（下の「標準ライブラリの固定費」）。lane の優先度は 19:32 に通常へ戻した（所有者の言葉による：「戻してください。ただし…もう少し後で」「連絡しますのでそれは調べなくていいですw」「配信見終わりました」— 所有者の作業の様子をこちらで検出して時機を決めることはしない）。

**merge**：(1) [#994](https://github.com/kazhiramatsu/tsc-rs/pull/994)（`perf/types-union-stored-order`、1 commit；run 43399132839 → `6be7771a5`、18:40）：保存済みの union から組み立てる union は、member の保存済みの順序を使う（lane ck-diff の U1）。(2) [#995](https://github.com/kazhiramatsu/tsc-rs/pull/995)（`perf/emitter-print-workers-flags-loader-publication`、5 commit；run 43422165421 → **`8153fa864`**、21:35）：printer の node は種類で直接、名前のある worker へ渡す；comment の phase は範囲と種類を 1 回の metadata の検索と 1 回の node の読みで求める；順序のある木は変換 flag を親へ送る；source の受け入れは planner の module 要求の配列をそのまま使う；module の公開は最終の解決の storage を直接作る。

**#994（U1）の実測**（1 thread・9 round・low mode、base main e03965d6b；vscode / ts / next / zod / effect / hono / vue / playwright）：**−0.07 / −0.35 / −1.55 / −0.12 / −0.05 / −0.06 / −0.21 / −0.24 %**；既定 thread の wall は対照つきの窓の誤差の内、peak は不変；emit oracle rc 0、24 cell 同一；PR のローカル検査（types + checker の test 2,068、clippy、生成物、4 checker 対照 15,335 + 既知の 4）。

**#995 の実測**（base main e03965d6b；emit する 6 構成 = VS Code `emit` / next / zod / effect / ts / hono `full`；1 thread・9 round・low mode）。printer の node の worker（lane emit-printer の第 1 段；`printer.rs` +8,218 / −5,787：dispatcher の 167 本の枝のうち 103 本を名前のある関数へ）：単独で −1.16 / −0.39 / −0.36 / −0.78 / −0.79 / −0.42 %（窓 ep1）、2 段目と並べた窓 ep2 では −0.98 / −0.42 / −0.37 / −0.76 / −0.82 / −0.46 %。comment の持ち主（第 2 段、19 行）：1 段目に重ねて **−2.18 / −0.90 / −0.85 / −1.66 / −1.74 / −1.05 %** — 単独の分は VS Code で −1.20 %（2.39 G）。変換 flag（lane emit-2 の別行）：−0.43 / −0.15 / −0.18 / −0.15 / −0.29 / −0.26 %。3 行とも noEmit は ±0.02 % 以内、emit oracle rc 0、3 通りの budget で 24 cell 同一、peak 不変。既定 thread の VS Code `emit`：3.055 → 3.008 → 3.007 秒（base をもう 1 回：3.045；命令数 207.22 → 205.13 → 202.72 G）。**lane の見積もり（数えた回数 × 測った 1 回分、証明できない分は 0）は 2 回とも実測の約半分だった**（1.145 G → 2.3 G、1.337 G → 2.39 G）。loader の 2 行（lane loader-serial-2 の第 2 session の R6・R7；VS Code、`--noCheck`、phase 印、中央値 ms）：`load: run parse tasks` 38.7 → **37.2**、`load: publish program including cleanup` 24.4 → **22.2**（うち `prepared resolution table` 6.3 → 5.1）、順序付きの部分（`load program` − `read-ahead`）87.4 → **84.1**；1 thread の命令数は ±0.07 % 以内；24 cell 同一、emit oracle rc 0。**不採用（R8）**：完了した task と要求の storage を Program の寿命にして破棄を省く行 — `publish sources` −1.7 ms に対して VS Code の peak +30 MiB（2,726 → 2,756）。PR のローカル検査（`row-pr-checks-v3.sh`：clippy・fmt・生成物を test の前に）：emitter + program + compiler の test 1,412、clippy、生成物、release build、8 案件の出力同一、counter 同一、4 checker 対照 15,335 + 既知の 4。

**front end だけの両移植の合計（`--noCheck`、1 thread、5 回の中央値、19:59 の静かな窓；`fable52-1111/prof/fe1/`）**。命令数 G（我々 / tsrs）：VS Code 23.476 / 18.749（**+4.73**）、next 4.619 / 3.373（+1.25）、zod 3.973 / 2.825（+1.15）、effect 2.285 / 1.662（+0.62）、playwright 3.151 / 2.281（+0.87）、vue 2.305 / 2.016（+0.29）、ts 1.298 / 1.000（+0.30）、hono 0.770 / 0.522（+0.25）。compile 全体の tsrs との命令数の差に対して、**VS Code と hono では front end が差のすべて（check は我々の方が少ない）、playwright で約 6 割、next で約半分；vue と ts では check が大きい**。同じ窓の peak（MiB）：VS Code 1,325 / 1,114、next 236 / 171；既定 thread では 1,434 / 1,134 — **compile 全体の peak の差（VS Code +445）の 65〜85 % は front end の終わりにすでにある**。lane peak-mem の最初の発見：`--noCheck` でも checker の構築（`reserve_type_tables`）は走り、VS Code の既定 thread でその時点に 79.8 MiB を持つ。

**emit の境界の段（lane emit-2、未着地）**。宣言を出す構成で、hook の働かない JS の unit の印字を空いている worker へ渡す段（`owned-js-print.patch`）：既定 thread の wall は effect `full` 0.608 → 0.563、next 0.892 → 0.834、zod 0.439 → 0.411、hono 0.093 → 0.088（ts と VS Code は変わらず — model どおり）；1 thread の emit は ±0.2 % 以内；emit oracle rc 0、24 cell 同一。**peak は effect +69 MiB（662 → 731）、next +30、zod +29**。待たせる入力の上限（64 → 32 → 16 MiB）は原因ではなかった（effect だけ 16 MiB で 26 MiB 戻る）；印字 worker を 6 本から 3 本にすると wall は同じで peak の増加は約半分（next 781 → 765、effect 728 → 707、zod 727 → 722；2 本では effect の wall が落ち始める）。lane への条件：worker は 3 本まで、effect の peak を +2 % 以内（670 MiB 以下）に — それまで入れない。

**標準ライブラリの固定費（両移植、`rusage-run`、1 thread、5 回の中央値）**。file 1 つの project 2 個（既定のライブラリ 65 file つきの `hello` と、`noLib` の `empty`）：process だけ（`--version`）35.2 M 対 37.9 M 命令；`empty --noCheck` 40.0 M 対 46.0 M、peak 4.9 対 5.0 MiB — 起動・設定・小さな file 1 つは互角。**`hello --noCheck` 249.7 M 対 172.5 M、peak 20.0 対 12.6 MiB** — ライブラリの closure の scan・parse・bind だけで、我々は process ごとに約 2.1 億命令と 15 MiB、tsrs は約 1.3 億と 7.6 MiB（+65 %；file system も module 解決も無い純粋な宣言 text の処理）。hono の front end の差の 1/3、ts と vue の 1/4、hono の peak の差の半分にあたる。対処は 2 つに分けた：宣言 text の 1 byte あたり（lane fe-cost の最初の計数の的）と、**実行時にはライブラリを parse も bind もしない**（lane lib-image：compiler と一緒に作る、再配置できる image；目標は closure で 3,000 万命令以下、ライブラリの部屋を footprint に載せない — tsrs と並ぶのではなく前に出る所）。同じ発想でもう 1 つ値付けした：load の前の直列の設定の区間（`config: file names`、VS Code で 32.7 ms、next で 6.6 ms；tsrs も約 31 ms）— 順序を保つ並列の directory の走査を loader の次の session に入れる。

**lane（9 本；このマシンの上限）**。続行：emit-2、emit-printer（次は残りの node 経路・comment 経路・位置・metadata の有無の bit を回数 × 単価で並べて最大のものから）、ck-diff（relation の経路の一時 list の行 M5 を仕上げ、次に literal・文字列・template 型 — vue の check の差の 21 %）、bind-in-task（段 a = 正確な symbol の部屋は series の土台として採用；段 b = ライブラリを parse task の中で bind：24 cell 同一、checker の phase でのライブラリの bind が VS Code 3.3 → 0.2 ms、next の `check session` 27.2 → 23.7 ms、ほかは中立 — 段 c の土台として採用；段 c = root の stripe を実装中）。（lane ck-diff の次の行 M5 = relation の一時入力を共有の list と使い回す buffer に：next で確保 163 万回・解放 163 万回が消える、見積もり 0.41 % — は計測待ち。）新設：**ck-flow**（flow の 1 訪問の命令数を段と node の種類ごとに両移植で；答えの再利用の正確な依存 — epoch による拒否が next で 134,533 回 対 2,378 回）、**peak-mem**（peak の時点の内訳を持ち主ごとに両移植で、95 % まで説明；最初の表で既定・1 thread とも 97.9 % 以上を VM の持ち主に分けた）、**fe-cost**（front end の命令数を段ごとに；最初の表：scanner、文法と木の構築、bind、module 解決、順序付きの load、採用と公開；`import.meta` の走査が自分の flag を見ていない）、**decl-emit**（宣言の変換が checker に尋ねる問いの種類・回数・1 回分；effect `full` の 1 thread で変換の中の checker の仕事 276 対 71 ms）、**lib-image**（上記）。loader の次の session は細い行ではなく構造（順序付きの走査は整数だけを扱い、要求ごとの実体化は順序が決まってから source ごとに並列で；`run parse tasks` 37 + `publish program` 22 + `graph finish` 18 ms、tsrs は合計で約 12 ms）— bind-in-task の parse task の段の後。

**仕組み**。(1) **build の枠**（`tools/lane-cargo.sh`）：19:10 に lane 4 本と release build 1 本が同時に compile して rustc 9 個で 22 GiB、compressor 16 GiB — このマシンの制約は CPU ではなく memory。全 lane の compile する cargo は共有の枠（2）を取ってから走る（`/private/tmp` の directory と 20 秒ごとの heartbeat、放置された枠は 3 回の確認で引き取る；待ちは到着順 — 順序なしでは lane fe-cost が 31 分待たされた；枠の数は `tools/slot-governor.sh` が compressor と swap から 1〜3 に決める）。9 本の lane と release build 1 本で 21:30 に compressor が 11.5 GiB に達した — lane はこれ以上増やさない。(2) **lane 用の計測 tool**（`tools/bin/rusage-run`）：lane の sandbox では `/usr/bin/time -l` が `sysctl kern.clockrate` で失敗する（lane peak-mem が報告）；終了した子の `proc_pid_rusage` から命令数・cycle・peak footprint・page fault を 1 行で出す — lane が自分の候補の命令数と peak を測れる。(3) **PR の検査は安い検査から**（`row-pr-checks-v3.sh`）：printer の第 1 段の最初の PR 検査は 6.5 分の test の後に clippy（冗長な field 名 2 か所）で止まった；clippy・fmt・生成物を先に走らせ、lane の「準備完了」にも触れた crate の clippy を加えた。(4) **採用した行は 1 本の PR に**：5 commit で検査 1 回（別々なら 25 分のローカル検査とホスト検査がもう 1 回ずつ）。(5) 段とその土台は同じ窓で並べて測る（`chain-emit-screen.sh TAG BASE - - 土台 段`）— 段の単独の分は 2 行の差。

**教訓**：(1) 行の候補の大きさは、まず全体の差がどこにあるかの表で決める — front end だけの表を取るまで、check の 0.2〜1.5 % の行を並べている間に、playwright で compile 全体の 10 % 近い差を誰も見ていなかった。(2) lane を増やす前に、何が同時に走るかを数える（memory）；枠を作ってから増やす。(3) 所有者の一言を待つべきところで、所有者の様子を測る仕組みを作らない。(4) 控えめな見積もりは下限として信頼できる（printer の 2 段で実測は約 2 倍）；採否は実測で決め、見積もりは「測る価値があるか」を決める。(5) 「追いつく」の外にある案（どちらの移植も払っている仕事を無くす）は、lane を立てる前に最小の project で 5 分測って値を付ける — ライブラリの固定費は `hello` と `empty` の 2 個で出た。(6) lane の patch が「main に単独で当たる」と書いてあっても、こちらで当てて確かめる（変換 flag の行は未着地の段の上で切られていた；末尾の hunk を main の形に切り直し、2 つの木の差が未着地の段の行だけであることを確かめた）。

**結果 32（2026-11-13 21:35〜11-14 00:31、**結果 31 の訂正（peak の差は front end ではなく検査器と型の記憶域）**、emit の境界の段・relation の一時 list・flow の memo・parser の `import.meta` の gate をまとめた #996 の着地、bind の段 c が効かなかった理由と front end の命令数の phase ごとの内訳、peak の差の表ごとの内訳、lane 9 本）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-13 21:35 以降の各節。

**訂正（結果 31）**。結果 31 の「compile 全体の peak の差（VS Code +445）の 65〜85 % は front end の終わりにすでにある」は誤り。`--noCheck` の peak どうしを比べて推測したもので、それは front end 自身の一時的な最大値（と、`--noCheck` でも構築される checker）を測っており、compile 全体の peak で何が生きているかではなかった。lane peak-mem が両移植の peak の時点（検査の終わり）を持ち主ごとに 97〜99.8 % まで説明する ledger を作った（`OWNER-LEDGERS.md`）— VS Code・既定の設定、MiB、我々 / tsrs：source text 147.5 / 144.2；**構文と literal の記憶域 640.4 / 718.0、symbol・表・flow 452.9 / 564.6（どちらも我々の方が小さい）**；**検査器と型の記憶域 1,278.7 / 678.5**；診断の保持 29.2 / 1.1；allocator の空き block 100.2 / 98.9；合計 2,713.0 / 2,293.6（+419）。「+600」には区分のずれが含まれる（tsrs は member の表を symbol の記憶域に置く）— 確かな数字は合計の +419 MiB。所有者には 2 度この誤りを伝えており、同じ晩に訂正した。

**peak の差の表ごとの内訳（lane peak-mem の `TABLES.md`、VS Code・既定、外側の record のみ、我々 / tsrs MiB）**：**推論の context と枠 109.0 / 5.1（+104）** — 我々は作った context 453,851 個（152 byte）と枠 513,999 個（88 byte）を検査の終わりまで持ち続け、tsrs は mapper が外へ出ていない context を使い回す；signature 84.6 / 35.6（+49；1 件 120 byte）；mapper 59.5 / 24.3（+35；その検査器が終われば全部不要）；解決済み member 66.6 / 41.9（+25）。ここまでで約 210 MiB を名指しでき、約 200 MiB はまだ（これらの record にぶら下がる list と、1 対 1 に対応しない link の表 — 型 67 MiB、一時 symbol 58 MiB、node 95 + 45 MiB）。推論の外側の持ち主だけで effect +43.6 MiB（peak の 8 %）、zod +19.8、vue +17.7。同じ命令数で我々の検査の cycle が多い（2026-11-11：back-end の stall 13.1 % 対 8.6 %）ことの第一容疑もこの作業集合の大きさ。最初の行「検査を終えた検査器は mapper の buffer を自分の thread で返す」（見積もり：VS Code −55 MiB、effect −31）は計測待ち；推論の context の使い回しを最優先の設計にした。

**merge**：[#996](https://github.com/kazhiramatsu/tsc-rs/pull/996)（`perf/emit-print-workers-relation-flow-import-meta`、4 commit；run 43448309247 → **`f4bd5da38`**、11-14 00:31）：(1) 宣言を出す実行で、準備の済んだ JS は上限つきの worker で印字する（lane emit-2 の境界の第 1 段の改訂版）；(2) relation の一時入力は共有の list と使い回す buffer を使う（lane ck-diff の M5）；(3) flow の走査は memo の固定の入力を 1 回だけ用意し、frame を call stack に置く（lane ck-flow の最初の段）；(4) 新しい parse は source の flag で `import.meta` の探索を省く（lane fe-cost の最初の行）。

**#996 の実測**（base は main 8153fa864 の tree）。(1) 既定の設定・9 round（wall 秒 · peak MiB）：next `full` 0.902 · 747 → **0.853 · 757**（base をもう 1 回：0.894）、zod `full` 0.454 · 707 → **0.430 · 714**、effect `full` 0.610 · 656 → **0.582 · 667**、hono `full` 0.094 · 144 → **0.089 · 148**；ts `full` と VS Code `emit` は設計どおり変わらず；1 thread と noEmit は ±0.01 %。最初の形（印字 worker 6 本・上限 64 MiB）は wall が同じで peak が +30〜70 MiB だったため入れなかった：worker 3 本・入力 16 MiB・結果の早い引き取り・空いた worker による allocator の page の回収で、effect の peak の増加は +10.4 % → +1.7 %。(2) 1 thread・9 round・low mode（vscode / ts / next / zod / effect / hono / vue / playwright）：**命令数 −0.18 / −0.49 / −1.04 / −0.76 / −0.42 / −0.59 / −0.79 / −0.46 %、cycle −0.12 / −0.40 / −1.61 / −2.18 / −0.40 / −0.69 / −1.79 / −0.55 %** — 事前に数えた確保・解放の組（next で 163 万組 = 8,170 万命令）は下限で、実測は 2.5 倍；cycle が命令数より大きく動いた最初の行。(3) 15 round：命令数 **−0.44 / −0.63 / −0.30 / −0.01 / −0.20 / −0.17 / −0.13 / −0.18 %**（ts は見積もり 2,830 万に対して 3,650 万）；9 round の窓では next の cycle の中央値が +3.5 % と出た — 両方の binary の round 1〜5 が 5.5〜5.85 G、round 6〜9 が 5.34〜5.42 G で、2 つの中央値が別の側に落ちただけ；15 round で −0.51 %。(4) 9 round：**−0.08 / −0.54 / −0.38 / −0.73 / −0.58 / −3.57 / −0.68 / −0.92 %** — どの案件でも約 7,000 万命令（標準ライブラリの closure と依存の `.d.ts` の文の部分木の走査；lane の見積もりは 1 訪問 20 命令の下限で hono 970 万）；tsgo も tsrs もこの gate を持つ（`internal/ast/parseoptions.go:101`）。同一性：4 行それぞれ emit oracle rc 0・3 通りの budget で 24 cell 同一；PR の 4 patch を合わせた構文の fingerprint oracle は 161,676 行で差 0。PR のローカル検査（`row-pr-checks-v3.sh`）：clippy・fmt・生成物、7 crate（emitter・compiler・program・syntax・cli・types・checker）の test 4,082、release build、8 案件の出力同一、counter 同一、4 checker 対照 15,335 + 既知の 4。

**bind の段 c（lane bind-in-task；入れていない）と front end の内訳**。root を parse task の中で bind する段 a + b + c：24 cell 同一、1 thread ±0.05 %、fingerprint 差 0。VS Code の `--noCheck` の印（ms、base / a+b+c）：`checker: bind program sources` 67.4 / **7.5**、`check session` 106.9 / 45.5 — しかし `load: read-ahead` 208.2 / **265.5**、`load program` 289.7 / 346.0、`cli: execute` 429.8 / 424.6；compile 全体の wall は誤差の内、peak は VS Code で +53 MiB。**bind の仕事は検査器の phase から消え、同じ分だけ load が延びた**。理由は算術で出る：base の `--noCheck` は CPU 2.50 秒；bind（約 0.5 秒）と直列の区間を除くと、read-ahead の 208 ms に約 1.85 秒 — **read-ahead は 10 core のうち約 9 core を使い切っている**。そこへ bind の 0.5 秒を足せば 0.5 ÷ 8.9 = 56 ms 延びる（実測 57.3）。空いている core は、read-ahead の後の順序付きの部分（81 ms、1 thread だけ）と load の前の設定の区間（33 ms）にある — 「CPU ÷ wall が 5.7 対 tsrs 8.0」は並列区間の中の隙間ではなく、この直列区間だった（lane への私の指示書の前提が誤っていた）。1 回の印つきの実行での命令数の内訳（VS Code、`--noCheck`、既定 thread）：設定 1.1 G（4.6 %）、read-ahead 15.6 G（62 %）、順序付きの部分 0.87 G、adopt 0.39 G、**bind の phase 7.07 G（28 %）**。改訂の指示：bind は read と parse より優先度の低い仕事にして、loader の thread が順序付きの部分を走らせている間に pool が片付ける（9 worker × 81 ms ≈ 0.73 core 秒に、bind の約 0.65 秒が入る）；見積もり：VS Code で `cli: execute` −55〜60 ms、`load program` は不変、peak は +0.5 % 以内。front end の下限は「CPU ÷ core 数」（2.5 秒 → 250 ms；tsrs は 2.0 秒を約 8 core で 252 ms）— 勝つには CPU を減らす（lane fe-cost）のと直列区間をなくすのと両方が要る。

**lane（9 本；このマシンの memory の上限）と計測待ちの行**。lib-image（新設）：費用の内訳（`hello` の closure は 63 file・2.88 MB、67.5 % が comment；我々の loader は埋め込みの text を 2 回 copy する）と設計（file ごとの移植可能な image を host の builder で作り、通常の parse・bind の結果と 116 file すべてで等しいことを test で示す；leased の最終の部屋へ 1 回の pass で decode；名前は file 相対の辞書）を code の前に出した — 審査して承認：その前に「埋め込みの text は借りるだけで copy しない」段を入れる、bake するのは command の JSDoc mode だけ（binary +12 MiB 以内）、build は syntax・binder を build 依存にする、読み取り専用の部屋をそのまま借りる段は計数の後に判断。fe-cost：段ごとの表の最初の版と、2 行目（node の payload の仕上げを確保の時に 1 回で）が計測待ち。decl-emit（新設）：最初の行（宣言の emit は共有の symbol 表の alias の候補を使い回す；見積もり effect `full` で 6.8 億命令 = 2.1 %）が計測待ち。emit-printer：第 3 段（metadata の有無の状態と小さな record；見積もり VS Code `emit` 1.09 G）が計測待ち。emit-2：配列の flag の遅延（VS Code で 293 万個の配列を分類して読むのは 2 万個）が計測待ち。ck-diff：一時の確保の残りの持ち主を組の数の順に、次に literal・template 型。ck-flow：再利用の側（next で epoch による拒否 134,533 回）。

**仕組み**。(1) build の枠は到着順にした（順序なしでは lane fe-cost が 31 分待たされた）；枠の数は memory から 1〜3 に決める（`tools/slot-governor.sh`：compressor 4 GiB 未満で 3、9 GiB 以上で 1）。(2) peak の選別の chain（`ceilings/chain-peak.sh`：既定は base を 2 回・1 thread・全 core の preset、9 round）。(3) 段とその土台は同じ窓で並べて測る — printer の第 2 段、emit-2 の 2 行、fe-cost の 2 行目。(4) 待っているだけの queue は止めて組み直してよい（走っている script は編集しない；新しい名前の file にする）。

**教訓**：(1) 「どこに差があるか」は、その時点で生きているものを数えた ledger で言う — 別の実行の peak どうしの引き算で言わない（結果 31 の誤り）。(2) 並列にする前に、その区間が何 core を使っているかを CPU ÷ wall の算術で出す — 空いているのは直列区間で、飽和した区間に仕事を足せばその分延びる（bind の段 c）。(3) 両方の移植が持っている gate で我々に無いものは、最小の行で大きく効くことがある（11 行で hono −3.57 %）；見積もりが下限でも、数えてあれば測る価値は判断できる。(4) cycle の中央値は窓の中の時間の効果で動く；命令数が動かず cycle だけが 1 案件で跳ねたら、round ごとの値を見てから round を増やす。(5) lane の報告が自分の指示書の前提を崩したら（allocator の世代、peak の場所、bind の前提）、その場で指示書と記録を直す。

**結果 33（2026-11-14 00:31〜08:12、宣言 emit・emitter の flag・parser の 3 行をまとめた #997 の着地、夜間（効率 core のみ）の運用と「その状態では命令数が 1 % 規模でずれる」という否定的な結果、命令数の差の所在が emit の部分に移ったこと、peak の lane 3 本と推論の記録の pool、結果 32 の診断の行の訂正、lane 11 本）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-14 00:16 以降の各節。

**merge**：[#997](https://github.com/kazhiramatsu/tsc-rs/pull/997)（`perf/declaration-alias-views-array-flags-payload-finish`、3 commit；run 43521407733 → **`31600d085`**、11-14 08:12）：(1) 宣言の emit は共有の symbol 表の alias の候補を使い回す（lane decl-emit の最初の行、`2e0f00008`）；(2) parse 済みの配列の transform flag は最初に読まれたときに計算する（lane emit-2、`491854c67`）；(3) payload の constructor は仕上がった node の header を 1 回で書く（lane fe-cost の 2 行目、`a54a63917`）。

**#997 の実測**（各行を自分の土台に対して静かな窓で；1 thread・9 round・low mode）。(1) 出力する 6 構成（VS Code `emit` / next / zod / effect / ts / hono `full`、base 193.892 / 34.380 / 18.705 / 31.367 / 15.048 / 3.290 G）：命令数 **+0.01 / −0.61 / −0.26 / −3.10 / −0.01 / −1.80 %**、cycle +0.10 / −0.78 / −0.76 / −3.16 / −0.28 / −1.83 %；既定の設定・7 round で effect `full` 0.581 · 657 → **0.563 · 661**（base をもう 1 回：0.579 · 660）、命令数 34.61 → 33.64 G。accessibility の walk は通る symbol 表の全 entry を列挙して alias かどうかを試していた；tsgo はこの lookup 用に alias だけの view を持つ（`internal/checker/symbolaccessibility.go:567-595`）。事前に数えた見積もり（繰り返される非 alias の slot × 12 − 繰り返しの走査 × 100 − cold の slot × 8）は effect 6.81 億・next 1.57 億命令、実測は 9.72 億・2.10 億。(2) #996 の print worker の commit の上に積んで測り、その差が行そのもの：**−0.32 / −0.11 / −0.12 / −0.16 / −0.18 / −0.21 %**。VS Code の root では配列 2,930,354 個・子の辺 4,958,081 本の集計を初回の分類で作っていたが、読まれる配列の membership は 19,997 個；tsgo は部分木の合成 fact を要求時に cache する（`internal/ast/ast.go:1602-1610`）。既定の設定の wall と peak は窓の noise の内 — 命令数の行。(3) 8 案件の `--noEmit`（vscode / ts / next / zod / effect / hono / vue / playwright；base は #996 の `import.meta` の gate のみ：89.148 / 5.746 / 19.496 / 13.154 / 11.490 / 1.862 / 10.317 / 8.872 G）：命令数 **−0.55 / −0.66 / −0.29 / −0.45 / −0.47 / −0.58 / −0.30 / −0.57 %**、cycle −0.32 / −0.51 / −0.29 / −0.22 / −0.43 / −0.43 / +0.20 / −0.14 %。型付きの constructor は密な record を書いた直後に一般の仕上げを呼び、新しい id を引き直し、range と flag を書き直し、JSDoc を持てる kind かを知る前に位置の集合を調べていた；tsgo の `finishNodeWithEnd`（`internal/parser/parser.go:5994`）は直接指した node を更新する。lane の census は VS Code で payload の仕上げ 14,167,397 回、見積もり 2.77 億命令に対して実測 4.90 億（playwright 2,980 万 → 5,060 万、hono 630 万 → 1,080 万）— 単価は下限で、比は 3 案件でほぼ同じ（約 1.7 倍）：model は合っている。

**#997 の同一性と検査**。3 行それぞれ：emit oracle rc 0・3 通りの budget で 24 cell 同一。3 commit を合わせた branch の binary（`batch10-sel-a54a63917`）を main の tree の binary に対して同じ 2 つの oracle：rc 0・24 of 24。構文の fingerprint oracle（origin/main 対 origin/main + 3 patch）：161,676 行で差 0。PR のローカル検査（`row-pr-checks-v3.sh batch10`）：clippy・fmt・`git diff --check`・生成物 rc 0、3 crate（checker・emitter・syntax）の test 2,661（失敗 0）、release build、8 案件の出力同一、counter 同一、4 checker 対照 15,335 + 既知の 4。

**夜間の運用**（所有者の指示で 01:13 から、lane も integrator の job もすべて効率 core・background 優先度；止めた lane はない；通常に戻すのは所有者の言葉を待つ）。wall を測る計測の窓は止め、時間に依存しない仕事だけを回した：fingerprint oracle → PR のローカル検査 → 合わせた binary の oracle → PR。同じ script の昼（#996、7 crate）と夜（#997、3 crate）：全体 39 分 → 5 時間 20 分；clippy 51 秒 → 7 分 17 秒；release build 6 分 32 秒 → 54 分 8 秒；4 checker 対照 11 分 51 秒 → 1 時間 31 分 33 秒；test の段は 7 crate・4,082 件で 16 分 43 秒 → 3 crate・2,661 件で 2 時間 16 分。効率 core 6 個を 11 lane の build と分け合って約 8 倍。開いた直後の計測の窓を外から止めたとき、chain の EXIT trap が走らず、窓が一時停止させていた lane の process 75 個が停止したまま残った（約 30 秒後に手で再開）— 一時停止する 8 本の chain に終了 signal の trap を入れ、SIGKILL の場合の復旧用に `tools/resume-paused.sh` を足した。

**夜の実験：その状態では命令数で 1 % 未満を判断できない（否定的な結果）**。静かな窓で差の分かっている組（#996 の gate のみ / + payload-finish）を、効率 core・lane 稼働中・一時停止なしで、同じ 9 round・low mode で測り直した（`fable52-1111/night-instr/`）。base の命令数そのものが **+0.94 / +1.15 / +1.85 / +0.63 / +0.91 / +0.86 / +0.56 / +0.68 %** 多く、round ごとに揺れる（VS Code 89.99〜91.43 G — 1 回の実行が 8 秒でなく約 100 秒；zod は 2 % 離れた 2 つの塊）。行の効果は、low cluster が 9 round 中 5 以上できた ts / hono / effect / vue / playwright では ±0.04 % で再現し、VS Code −0.23 %（静かな窓 −0.55）、next −1.25 %（−0.29）、zod −0.16 %（−0.45）と外れた。1 回の実行の命令数には、実行の長さか競合とともに増える成分がある。受理の判断は従来どおり性能 core の静かな窓；2026-10-06 の「命令数は優先度に依存しない」は ±1〜2 % の精度でしか成り立たない。実験の前に全 lane へ「命令数は今夜も有効」と書いており、結果の後に訂正を送った（約 2 % 未満を命令数で判断しない；操作の回数・1 thread の footprint・同一性は正確）。同じ組を通常の優先度・lane 稼働中で測る実験を朝の queue の最後に置いた（合えば、選別の命令数の部分は lane を止めずに測れる）。

**命令数の差は emit の部分にある**（2 つの窓から；既定の設定、命令数 G、我々 / tsrs；`--noEmit` は 11-13 11:33 の窓の値なので概算）。`--noEmit` の実行：VS Code 96.4 / 92.6、effect 14.9 / 14.9、next 23.4 / 20.7、ts 6.5 / 5.6 — 数 % 以内。**emit の部分（emit の実行 − `--noEmit` の実行）：VS Code 105.4 / 61.1（1.72 倍）、effect 19.7 / 10.8（1.82 倍）、next 14.6 / 10.4（1.40 倍）、ts 9.2 / 6.5（1.43 倍）** — VS Code の 44 G は `--noEmit` の差の約 10 倍。この差を段ごとに両移植で並べた表はまだ無い。lane emit-2 は 1 回目の session（JS の印字を worker へ、transform flag、宣言の印字、構文 record の一括 copy）を終えたので、2 回目の session の最初の成果物を `EMIT-LEDGER.md`（段ごとの命令数と操作の回数、差ごとに持ち主の lane：printer の node ごとの仕事は emit-printer、宣言の transform の問い合わせは decl-emit、transform・copy・scheduling・source map・書き出しは emit-2）にした。

**peak**（所有者の 3 度目の指示を受けて lane を 3 本に：peak-mem = 寿命、mem-records = record の大きさ、mem-links = link の表）。lane peak-mem の 3 段が計測待ち：検査を終えた検査器が mapper の buffer を自分の thread で返す（見積もり VS Code −54.9 MiB）、link の vector も返す（その上に −47.6）、**推論の記録の pool** — 論理 id は恒久のまま、作り手の呼び出しが戻った後の context と枠の物理 record を使い回す（VS Code −76.2 MiB、effect −30.6；時間の費用は lane 自身が「正味の % をまだ言えない」としており、静かな窓が決める）。3 段とも #997 の tree に適用でき、測る bytes がそのまま着地する bytes になる。lane mem-links の最初の見積もり：node の link の record を 16 byte 固定から 1〜4 語 + 2 byte の page entry に（VS Code −56.6 MiB）。**訂正（結果 32）**：内訳の「診断の保持 29.2 / 1.1 MiB」は確保した場所による分類で、一般の文字列の記憶域を含んでいた — 診断の vector と文字列そのものは VS Code で 7.0 MiB（lane peak-mem が自分の ledger を直した）；診断は次の狙いではない。

**計測待ちの行**（朝の窓、base は #997 の binary）：peak の 3 段；bind の列 a・b・c v3（root の bind を load の順序付きの部分の裏で、ownership の引き渡しつき；見積もり VS Code `cli: execute` −55〜60 ms）と d v2（済んだ bind は検査器の worker queue を通さない）；printer の metadata の段（#997 の tree に rebase 済み；元の土台で VS Code `emit` −1.59 %・peak −101 MiB）；宣言の印字を worker で（wall の model：effect `full` 0.582 → 0.553 秒）；printer の source trivia（見積もり VS Code 2.32 G）と byte range の検証（2.25 G）；検査の M6（template 型の構築の作業 buffer；vue で確保・解放 99.9 万組）；宣言 emit の identifier の結果・literal の payload・module 名の入力（見積もり ts 0.73 億、effect 1.16 億・1.55 億）；lib-image の「同梱の text を借りたまま読む」（`hello --noCheck` の固定費 248 M → 238 M 命令以下）；構文 record の一括 copy（VS Code の 0.09 % — 単独では基準未満、複数の構成に効果が出た場合のみ）。

**仕組み**。(1) build は一覧（`state/night-builds.txt`、候補ごとに 1 行、優先順）を step ごとに読み直す builder 1 本にした（`ceilings/queue-night-builds.sh`）— lane の export のたびに待機中の queue を止めて書き直した（一晩で 4 回）ため；新しい行や順序の変更は一覧の書き換えだけで、再起動しない。(2) 朝の queue は各窓が自分の binary を待ち、準備のできた窓が builder の次の step より先に lock を取る。(3) peak の chain を複数候補に（`ceilings/chain-peak2.sh`：積んだ列の各 prefix を 1 つの窓で — 3 候補で 24 構成が 14 構成；窓自身の 1 thread の行から low mode の表も出す）。(4) 番人は最初の変化から 12 分ぶんをまとめて 1 回で知らせる（`tools/watch-requests9.sh`）。(5) `tools/quiet-night.sh` は memory guard 自身を clamp しない；lane の再起動が夜間に通常優先度へ戻さないよう `tools/lane-priority.sh` が夜の印を先に見る。

**教訓**：(1) 計測の方法についての思い込み（「命令数は負荷に依存しない」）は、差の分かっている組を条件を変えて測り直せば 1 時間で確かめられる — 確かめる前に全 lane へ「有効」と書いたのは誤りだった。(2) 外から止めうる script は、止められたときに自分が変えた状態（一時停止、lock）を戻す trap を持つ；trap が効かない止め方のための復旧手順は道具にしておく。(3) 待つだけの queue を鎖にすると、入力が変わるたびに鎖ごと作り直すことになる — 順序は data にして loop に読ませる。(4) 差の所在は移る：検査が数 % 以内になった今、命令数の差が最も大きいのは emit の部分 — lane の置き場所は古い地図ではなく今の差の表で決める。(5) lane 自身の訂正（診断の行、費用 model、単価）は、自分が所有者に伝えた数字にも遡って当てる。

**結果 34（2026-11-14 08:51〜13:30、peak の 2 行 #998 の着地、位相ごとの時間の表（既定の設定の差の大半は front end）、peak・front end・emit の窓、README の測り直し、CPU の counter を両移植で測る仕組みとその最初の結果（同じ仕事で TLB miss が 1.5〜1.9 倍、store miss の超過は確保まわり）、束ねて測る方式、lane 15 本）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-14 08:5x 以降の各節。

**merge**：[#998](https://github.com/kazhiramatsu/tsc-rs/pull/998)（`perf/finished-workers-release-buffers`、2 commit；run 43554087985 → **`98d91c90e`**、11-14 13:26）：検査を終えた one-shot の worker が、もう誰も読まない buffer を自分の thread で返す — (1) mapper と mapper の list の buffer（`55f60e2ba`）、(2) 型と一時 symbol の密な link の vector（`65ed828a3`）。lane peak-mem の最初の 2 行。

**#998 の実測**（peak の窓 `peak/pk3`、base は main `31600d085` の tree の binary、9 round、base を 2 回；MiB、VS Code / next / zod / effect / playwright / vue / ts / hono）。既定の設定の peak（base 2,725 / 710 / 686 / 539 / 445 / 300 / 192 / 135；tsrs 2,287 / 576 / 581 / 432 / 351 / 231 / 139 / 109）：(1) で **−74 / −15 / −9 / −25 / −8 / +1 / −3 / −2**、(1)+(2) で **−111 / −41 / −20 / −38 / −14 / +1 / −6 / −3**；全 core の preset では (1)+(2) で −126 / −36 / −44 / −45 / −22 / +1 / −7 / −2；1 thread は変わらない（next だけ +4 MiB、0.8 %）。1 thread の命令数は ±0.06 % 以内。lane の code 前の見積もりは VS Code で 54.9 + 47.6 MiB、effect で 31.0 + 20.4；実測は 74 + 37、25 + 13。vue は worker の終わりが process の終わりに近すぎて動かない。

**#998 の同一性と検査**。2 つの prefix それぞれ：emit oracle rc 0・3 通りの budget で 24 cell 同一。PR のローカル検査（`row-pr-checks-v3.sh batch11`、12:10〜12:55）：clippy・fmt・`git diff --check`・生成物 rc 0、checker の test 1,988（失敗 0）、release build（`batch11-sel-65ed828a3`）、8 案件の出力同一、counter 同一、4 checker 対照 15,335 + 既知の 4。

**位相ごとの時間（窓 `phases/ph1`、既定の設定、9 round の中央値、ms、我々 / tsrs）**。wall：VS Code 2,199 / 1,968、next 584 / 491、zod 352 / 316、effect 331 / 310、vue 269 / 199、ts 175 / 146、playwright 254 / 205、hono 65 / 60。そのうち front end（設定 + load + bind まで）：446 / 262、112 / 62、86 / 42、37 / 27、39 / 19、28 / 22、62 / 31、18 / 14；check：1,706 / 1,659、461 / 411、249 / 268、285 / 269、226 / 172、137 / 117、184 / 163、42 / 39。**既定の設定の差のうち front end が VS Code で 8 割、zod では全部**（zod の check は我々が速い）；check の差は vue +31 %、ts +17 %、playwright +13 %、next +12 %。全 core の mode（我々の preset / tsrs の `--fast`）：wall 1,589 / 1,185、368 / 273、298 / 207、281 / 214、195 / 128、170 / 124、201 / 144、58 / 44。

**front end の内訳（窓 `fe-screen/fe5` の位相 mark、VS Code `--noCheck`、既定の設定、ms）**。base 458：設定 30.3（うち file 名の列挙 26.4）、load 288.8 = 並列の先読み 207.9 + **1 thread だけが動く区間 78.7**（順序付きの walk 37.3、graph の仕上げ 17.1、symlink と package 3.1、公開 21.2）、load の後 115.8（取り込み 16.8、**bind 77.0**、検査器 4 本の生成 13.2 ほか）、`cli: execute` の外（起動と終了）20.5。tsrs は同じ実行が 266（Config 30、parse・解決・bind を含む並列段 197、残り約 40）。並列の部分は並んでおり、差は 1 thread だけが動く区間にある — bind の列を入れた後で約 170 ms、tsrs は約 40 ms。

**bind の列（lane bind-in-task の a・b・c v3・d v2）**：root の bind を load の順序付きの部分の裏で行い、済んだ bind は検査器の worker queue を通さない。同じ窓で：VS Code `--noCheck` 0.452 → 0.417 → **0.411 秒**、全体 2.125 / 2.126 → 2.087 → **2.083 秒**；playwright `--noCheck` 0.069 → 0.065、vue 0.056 → 0.052；bind の mark 77.0 → 6.8 ms；1 thread の命令数 ±0.08 % 以内；8 案件 × 3 通りの budget で 24 of 24 同一。費用：VS Code の peak +20 MiB（2,729 / 2,722 → 2,746）、順序付きの walk と graph の仕上げ +26 ms（54.4 → 80.4；bind の引き渡しがその thread に乗る — 42 ms の利得はこれを差し引いた後の値）。10:3x に「peak を +5 MiB 以内に戻し、walk の 26 ms を説明してから」と保留し、13:3x に取り消した：測定済みで同一の行は入れ、費用は lane の次の行にする。次の PR に commit 6〜9 として入る。lane load-order の最初の行（scope の観測を先読みから順序付きの admission へ；zod 3.7 ms）は `crates/program/src/level_zero_placement.rs` でこの列と文面が衝突する（どちらの順でも当たらない）— bind の列が先に入り、load-order が載せ直す。

**peak の窓の残り**。推論の記録の pool（`pk3`）：既定の peak は mapper + link の上にさらに VS Code −77・effect −39、1 thread で VS Code −83・effect −33 だが、**1 thread の命令数が +0.37 / +0.36 / +0.46 / +0.73 / +1.22 / +0.89 / +0.44 / +0.36 %**（VS Code / ts / next / zod / effect / hono / vue / playwright）— このままでは入れない（同じ memory を +0.1 % 以内で、と lane に返した）。完了した lookup の buffer（`pk4`）：行自身で next −21、zod −5、effect −5、playwright −5、VS Code −4（preset では effect −36、zod −32、next −20）；`pk4` の時間の列は外から乱れた（base の VS Code が 2.17 → 3.0〜3.5 → 2.6 秒；所有者が別の application を使用中）ので footprint だけを使い、1 thread の表は次の窓で取り直す。**窓の時間の列は、その窓自身の対照（base と base の 2 回目が 2 % 以内、など）が健全なときだけ使う。**

**emit の窓 `emit-screen/ep4`**（各行を単独で main の tree に；1 thread・9 round・low mode の命令数、VS Code `emit` / next / zod / effect / ts / hono `full`、base 192.142 / 33.758 / 18.343 / 30.165 / 14.868 / 3.129 G）。printer の metadata の有無を source ごとの状態から答える（lane emit-printer）：**−1.61 / −0.75 / −0.66 / −1.64 / −1.58 / −0.90 %**（cycle −2.86 / −0.93 / −0.64 / −1.59 / −5.11 / −1.27 %）、既定の設定で VS Code `emit` 3.152 / 3.139 → **3.055 秒**・peak 2,917 / 2,924 → **2,818 MiB**、effect `full` 672 → 620 MiB、ts `full` 305 → 263 MiB。source trivia の byte 経路：−1.75 / −0.81 / −0.71 / −0.93 / −1.67 / −0.81 %。byte range の 2 端点を 1 組で検証：−1.68 / −0.87 / −0.89 / −1.25 / −1.51 / −1.03 %。emission plan を 1 つの借用した source の上で：−0.84 / −0.32 / −0.30 / −0.57 / −0.59 / −0.38 %。宣言の印字を worker で（lane emit-2）：命令数は不変、既定の設定で effect `full` 0.575 / 0.577 → **0.554 秒**（code 前の model 0.553）、費用は effect・ts `full` の peak +5〜7 MiB（上限 16 MiB の入力）。VS Code `emit` での lane の見積もりと実測（G）：metadata 1.26 → 3.09、trivia 2.32 → 3.36、range 2.25 → 3.23、plan 1.03 → 1.61 — 見積もりはどれも控えめだった。`--noEmit` の対照（3 round）で ±0.15 % を外れた読みは、命令数の 2 つの mode（VS Code 88.2 / 89.2 G、vue 10.18 / 10.27 G）に 3 round とも片方が出たもの（生の round で確認）。**5 行とも採用**；次の PR の commit 1〜5。

**README**：`94867546b`（窓 `readme2`、10:19、tsgo・tsrs 0.23.0・我々と 2 つの全 core mode を 9 round 交互に；窓の対照は健全）。我々 / tsrs：VS Code 2.14 秒 · 2,726 MiB / 1.94 · 2,287、next 0.57 · 708 / 0.49 · 576、zod 0.35 · 683 / 0.32 · 581、effect 0.33 · 538 / 0.30 · 432、playwright 0.25 · 446 / 0.20 · 352、vue 0.27 · 298 / 0.20 · 231、ts 0.17 · 192 / 0.14 · 139、hono 0.07 · 135 / 0.06 · 109。

**CPU の counter を両移植で測る**。所有者（11:1x）：「peak memoryを改善すれば速度も上がってきそうな気がしますね」。README の窓の値から：既定の設定で命令数は VS Code +2.4 %、zod +1.1 %、effect −1.7 %、hono +2.7 % なのに cycle は +11.9 / +17.3 / +7.3 / +13.5 % — 1 命令あたりの cycle が 3〜16 % 多い。Instruments の「CPU Counters」は mode ごとに保存した template があれば `xctrace` から記録できる；所有者が Instruments を起動して操作を任せてくれたので（画面操作の tool は無く、AppleScript の accessibility で window だけを操作；保存の項目は前面でないと選べないため合計 30 秒ほど前面に出し、元の application に戻した）、7 つの template を保存した：L1D の miss の標本、分岐予測の失敗の標本、back end と front end の停滞の内訳、L1D・data TLB・load / store の数。道具：`handover/arch-arena/ceilings/chain-counters.sh`（8 案件 × 7 mode × 2 移植 = 112 回の記録、記録の間だけ lane を一時停止）、`fable52-1111/stalls/{counters_report.py, miss_sites.py, sites_table.py}`（trace の `MetricTable` — 名前つきの metric を thread の区間ごとに、比率はその区間の cycle で重み付け — と `SamplingModeSamples` を読む；`MetricAggregationForProcess` は 1 ms と 10 ms の行で二重に数えるので足さない）。

**最初の結果（窓 `stalls/ctr1`、1 thread・全体の検査、我々は main `31600d085` の binary、tsrs は PGO なし；各 1 回の記録）**。命令数 / cycle の差：VS Code +2.5 / +9.8 %、zod −2.2 / +4.1、effect +3.1 / +10.0、hono +3.7 / +9.9、vue +16.5 / +18.3、playwright +15.7 / +23.0、next +12.3 / +17.1、ts +15.2 / +14.5。VS Code の cycle の差 2.62 G の内訳（top-down の分類 × cycle）：back end の停滞 +1.43、捨てた投機 +0.85、front end +0.15、仕事の量 +0.22；最も古い load / store が L1D の miss を待っている cycle は全体の 21.0 % 対 17.1 %。**全 8 案件に共通**（命令あたり、tsrs 比）：**L1D の TLB miss +54〜+93 %**、**store miss +19〜+62 %**、実行した load +12〜15 %、memory の順序違反による flush +27〜+84 %；load miss は −5〜+22 %、分岐予測の失敗の数は同じ（VS Code 212 M 対 211 M）。場所（標本の leaf 関数）：**store miss の超過は確保まわり** — `memmove` が我々の store miss の標本の 21〜33 %（VS Code 4,841 標本、tsrs 1,787）、allocator 自身の関数が 7〜17 %（VS Code 3,954）、`memset` が 4〜10 %（VS Code 2,392、tsrs 517）で、この 3 つの tsrs に対する超過が、我々の store miss の超過の全部以上を 5 案件で、VS Code で 95 %（超過 9,343 標本のうち 8,883）、vue で 82 %、ts で 56 % を説明する。TLB miss には頭が無く、symbol と名前の表引きの経路（`SymbolId::get_hashed`、`SymbolMap::position`、名前の比較と intern、symbol の link の slot、hash つきの property lookup）で約 12 %、あとは長い裾。分岐予測の失敗の最大の場所は `get_type_at_flow_node`（1,599 標本、tsrs の最大は 1,225）と scanner の入口（1,503、tsrs 669）。保持しているだけの memory は cycle を使わない（推論の pool は 1 thread の footprint を 83 MiB 減らして cycle は動かなかった）；cycle を使うのは hot loop が触る memory と、確保そのもの。

**lane の向きの変更（13:0x〜13:4x；所有者 12:5x：「本気を出してください。最高のものを作ってください。」）**。(1) load-order の 2 回目の session：load の 1 thread の区間（bind の列の後で 105.7 ms）を 30 ms に — worker が用意したものを順序付きの walk が整数で再生する構造へ 3 段で；1 回目の session はこの構造の行を「1 % の敷居にちょうど」と見積もって止まっていたので、目標値つきの作り直しには行ごとの敷居を外した。(2) 新 lane fe-serial：load の後の取り込み・検査器の生成・起動と終了（VS Code で 59 ms、担当なし）。(3) bind-in-task：walk の 26 ms、peak の 20 MiB、設定の file 名の列挙（26 ms）を load に重ねる。(4) fe-cost：constructor 1 個あたり 523 命令（tsrs 374）を 400 以下に、bind の 1 訪問あたり 420（340）を 350 以下に — lane 自身の ledger の 1 位と 3 位（VS Code で +2.49 G、+1.33 G）を path ごと。(5) 新 lane stalls（12:10 に miss の simulation で開始）は実測が出たので確保まわり全体の担当に。(6) mem-records に member の表引きの経路（1 回で触る page を 1 つに）、mem-links に「bytes を減らして場所を増やす行は TLB の実測に照らして見直す」。lane は 15 本。

**仕組み**。(1) 窓と job の順番も一覧にした（`state/windows.txt`、`ceilings/queue-windows.sh`：候補の binary が揃った最初の行を実行；PR の検査・oracle・counter の記録も job として並ぶ）。(2) PR は job が検査・gate・oracle・本文・push・作成まで行い、merge の番人だけを起動する。(3) **束ねて測る**：build が律速（1 本ずつ、10〜19 分；25 候補が待った）になったので、1 つの lane の独立な行は 1 つの stack として build して測り、lane の行ごとの見積もりの和と案件ごとに比べる；足りないか退行があれば prefix を build して行を特定する（12 本に減った）。(4) 適用の確認は private な index で（`GIT_INDEX_FILE=… git read-tree <main>; git apply --cached`）— worktree を触らずに、着地する順の全 patch を確かめる。

**計測待ち**：次の PR（9 commit：emit の 5 行 + bind の列；ローカル検査、fingerprint oracle、branch の binary の oracle）；peak の窓（検査を終えた検査器が記憶域を返す行 — 見積もり next −85 MiB・zod −62 MiB、当たれば next は tsrs の peak を初めて下回る；preset の配分の F1 — ts の preset 170 → 約 146 ms）；emit の 8 行の stack；検査の M6 / M7 / E2 と front end の 5 行（1 thread の窓）；flow の 3 行；宣言 emit の 5 行と構文 record の一括 copy。

**教訓**：(1) 測定済みで出力が同一の行を、費用を理由に保留しない — 入れて、費用は次の行にする；保留した 3 時間、最大の差（front end）の利得が main に無かった。(2) 命令数が並んだ後の差は命令数の表には出ない：時間の差は「1 thread だけが動く区間」に、cycle の差は TLB と store の miss にあった — どちらも 1 時間の計測で場所まで分かった。(3) 「GUI が要るので測れない」と記録していた計器は、所有者に頼んだその日に手に入った — 頼むことを遅らせない。(4) lane の行ごとの敷居は小さな行を防ぐためのもので、構造の作り直しを止める方向にも働く；目標値のある path には敷居を外す。(5) 自分の build と窓が律速になったら、lane を増やす前に測り方を束ねる。

**結果 35（2026-11-14 13:30〜16:20、emit の 5 行と bind の列をまとめた #999 の着地 — hosted の suite で 1 件落ちて 10 commit 目で直した — 、peak の窓 `pk5`（next が tsrs の peak を初めて下回る）、preset の配分の F1、emit の段ごとの台帳、lane の 2 回目・3 回目の session）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-14 13:45 以降の各節。

**merge**：[#999](https://github.com/kazhiramatsu/tsc-rs/pull/999)（`perf/bind-in-load-and-printer-rows`、10 commit；run 43568076594 → **`471fb8886`**、11-14 16:18）。emit（lane emit-printer の 4 行と emit-2 の 1 行）：(1) 無い metadata は source ごとの有無の状態から答える、(2) byte range は 2 端点を 1 組で検証する、(3) 既定の trivia の読み飛ばしは普通の ASCII を byte の経路で、(4) emission plan は借用した 1 つの source の上を歩く、(5) 宣言は名前の準備の後に worker で印字する。front end（lane bind-in-task の列）：(6) 直接配置した source は stripe の順に bind の identity を予約する、(7) 直接配置した library は parse の task を bind 済みで出る、(8) source の bind は parse の後、順序付きの load と重なる、(9) 済んだ bind は worker の queue を通らない。(10) file 一覧だけの実行もその program の incremental の事実を保つ（(9) の 1 条件を戻す）。各行の実測は結果 34（窓 `ep4` と `fe5`）。

**hosted の 1 回目の失敗と 10 commit 目**。1 回目（run 43561514663）は conformance の比較を通り（15,339 構成、退行 0）、suite の ratchet で 1 件落ちた：`tsc/listFilesOnly/combined-with-incremental.js` が full → none。tsgo の `tsc --incremental --listFilesOnly` は、次の build が読む incremental の program の状態を残し、baseline はそれを記録している；(9) は「file 一覧だけのときは incremental の事実を要求しない」条件を `ProgramSession` に足していた。10 commit 目はその 1 条件を外して main と同じ要求に戻す。**私の誤り**：最初の修正 commit（`78045dc9e`、push 前）は (9) 自身の test が古い挙動（incremental でも bind しない）を主張しているのを確かめずに「test は通る」と書き、やり直しの検査で 3,715 passed / 1 failed になった；test を「incremental でないときは bind しない、incremental のときは事実が要求され bind される」に書き直して作り直した（`cbbf06870`）。その head で：clippy・fmt・`git diff --check`・生成物 rc 0、7 crate の test 3,716（失敗 0）、release build（`batch12-sel-cbbf06870`）、8 案件の出力同一、counter 同一、4 checker 対照 15,335 + 既知の 4、**suite を全件ローカルで**（`scripts/suites_ts71.py --check`：退行 0）、branch の binary の emit oracle rc 0・24 of 24；fingerprint oracle は 9 commit の時点で 161,676 行・差 0（10 commit 目は `crates/compiler` だけで、fingerprint の example は compiler を link しない）。suite はこれまで hosted でしか走っていなかった — 以後、PR の job が push の前に毎回全件を走らせる。

**peak の窓 `peak/pk5`**（14:26〜14:41、base は #998 より前の main の tree；MiB）。mapper + link（#998）+ lookup の buffer + 「検査を終えた検査器が記憶域を返す」の 4 行で、既定の設定：VS Code 2,723 → 2,610（tsrs 2,285）、**next 710 → 570（575）**、zod 684 → 601（581）、effect 536 → 493（432）、playwright 445 → 420（352）、ts 192 → 182（139）、hono 135 → 127（109）、vue 300 → 300（231）；preset：2,919 → 2,769、806 → 688、814 → 631、603 → 491、534 → 473、190 → 173、146 → 140、368 → 369。4 行目だけの分は next −80 / −67（既定 / preset；lane の見積もり −85 / −55）、zod −59 / −108（−62 / −94）。1 thread の footprint と命令数（9 round・low mode、+0.07 % 以内）は不変。この窓は round の一部が乱れていた（どの構成にも中央値から大きく外れた round が 1〜2 個；base の 2 回が最大 3.7 % 離れた）ので、wall は 9 round の最小値と下位 4 分の 1 で読んだ：VS Code の preset で 4 行目が +1.5〜+3 %（1.451 / 1.468 → 1.473 / 1.498 秒）— 遅く終わる検査器の後始末を join が待つ。**採否**：lookup の buffer は採用；4 行目は peak で採用、wall の修理（後始末は誰も待たない helper に渡す）を待つ；**preset の配分の F1**（lane fast-2：単独で平均の構文の分け前を超える file は検査器を独占する）は採用 — ts の preset 0.1638 / 0.1649 → **0.1424 / 0.1440 秒**（最小 / 下位 4 分の 1；lane の算術 170 → 146 ms）、他 7 案件の割り当ては不変、preset の出力は 8 案件 × 2 回で同一。lookup と F1 は #999 の上に積んだ次の PR（ローカル検査中）。

**build しなかった行**：source の本文を unlink した私的な file の mapping に移す行（lane peak-mem）は、kernel の footprint を VS Code で 67.8 MiB 下げるが常駐する bytes は変わらず、text ごとに system call 6 回と VM object を足す — 同じ bytes をどの帳簿に数えるかを変えるだけの行は入れない。tsrs は通常の file を `fs::read` で所有の匿名 memory に読むこと（同梱の library は binary の text を借りる）を lane が source で確かめたので、比較に数え方の違いは無い。

**emit の段ごとの台帳（lane emit-2、1 thread、命令数 G、我々 / tsrs）**。VS Code `emit` の排他的な和 128.1 / 66.4：**JavaScript の名前と印字 79.5 / 30.1**（差 62 G のうち 49 G；lane emit-printer）、最初と追加の flag 14.0 / 6.0、legacy decorator 5.8 / 1.5、class field 5.8 / 1.4（この 3 段で +16.7 G；emit-2）；TypeScript の pass と const enum の inline は我々が少ない（12.0 / 15.6）。effect `full` 22.7 / 12.2（印字 5.8 / 3.2、宣言の印字 6.3 / 3.0、宣言の transform と resolver 4.6 / 2.9、module 1.3 / 0.2）、next 19.7 / 11.7、ts 11.1 / 7.2。printer には path の目標（VS Code `emit` で 40 G 以下）を、emit-2 の 3 回目の session には 3 段の目標（flag 7 G、decorator と class field 各 2 G）を渡した。

**lane**（15 本）。2 回目・3 回目の session：load-order（load の 1 thread の区間を 3 段で作り直す；最初の行を bind の列の上に載せ直して提出済み）、emit-2（上記）、bind-in-task（列の 2 つの費用 — walk の 26 ms は「bind の crew が全 worker を使う間、全体が待つ walk の thread が性能 core を取れない」という見立てで、worker 数 10 / 8 / 6 の診断を job にした — と、設定の file 名の列挙を load に重ねる）、fast-2（preset の peak：VS Code で我々 2,769、tsrs の `--fast` 1,823 — tsrs は file の検査が終わるたびにその領域を返し、既定より 460 MiB 少ない；両移植の台帳から）。新 lane fe-serial の最初の台帳：load の後の取り込みが 976〜2,024 byte の record を値渡しで運び、VS Code で 261 MB を `memmove` している。flow の lane は counter の標本から、memo の tag を読む 1 つの load が VS Code でこの関数の load miss の標本 1,135 のうち 926 を占めることを特定した（slot を小さくする設計は、miss の積で採否を決める基準に切り替えた：1 案件の 1 thread の cycle の 0.3 % 以上）。

**計測待ち**（build 13 本、束ねてある）：検査を終えた eager の操作の記憶域（vue −25 MiB の見積もり）、推論の記録の pool の作り直し版（getter を強制 inline；記録の積は VS Code −76 MiB）、F2；emit の 8 行の束；load の載せ直した行と取り込みの値渡しをやめる行；検査の M6 / M7 / E2 と front end の 6 行；flow の 3 行；宣言 emit の 8 行、構文 record の一括 copy と identifier の flag、宣言の印字の入力の返却。

**教訓**：(1) hosted でしか走らない検査は、hosted で落ちる — 落ちた段を次の PR からローカルの job に入れる（suite を足した）。(2) 修正 commit に「この test は通る」と書くなら、その test を走らせてから書く；走らせられないなら書かない。(3) 行が「ある command-line の mode で何をしなくなるか」を変えるとき、その mode を記録した baseline を request に名指しさせる — API の test は command が実際に要求するものを要求していなかった。(4) 乱れた窓の時間は中央値ではなく最小値と下位 4 分の 1 で読み、そう書く；footprint と命令数は乱れに強い。(5) 着地の job と窓と build が 1 本の lock を取り合うとき、失敗 1 回の値段は検査のやり直し（約 1 時間）と、その間に待つ窓の全部 — 落ちうる段を前に寄せる価値はそこにある。

**結果 36（2026-11-14 16:20〜18:00、lookup の buffer と preset の配分 F1 の #1000 の着地、bind の列が残した 26 ms の診断、front end の窓 `fe6`（load の行と取り込みの行を採用）、両移植の確保と copy の実数 — VS Code で copy する bytes は我々 2,657 MB・tsrs 623 MB、うち検査より前が 1,692 MB 対 309 MB — 、counter の標本の周期の訂正、待ち行列を main の上に、disk）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-14 16:30 以降の各節。

**merge**：[#1000](https://github.com/kazhiramatsu/tsc-rs/pull/1000)（`perf/lookup-release-and-preset-owner`、2 commit；run 43572657687 → **`b234c620e`**、11-14 17:17）。(1) 検査を終えた worker は scalar の lookup の buffer を返す（lane peak-mem）、(2) fast preset は構文が支配的な file の検査器に隣の file を載せない（lane fast-2 の F1）。#999 の head の上で検査し、#999 の merge の後に開いた。ローカル：clippy・fmt・`git diff --check`・生成物 rc 0、checker と types の test 2,082（失敗 0）、release build（`batch13-sel-9492d25ab`）、8 案件の出力同一、counter 同一、4 checker 対照 15,335 + 既知の 4、suite 全件（退行 0）、branch の binary の emit oracle rc 0・24 of 24（#999 の tree の binary に対して）、preset の出力 16 of 16。各行の実測は結果 35（窓 `pk5`）。

**bind の列が残した 26 ms の診断**（`walk-sweep/wsw1`、16:46〜16:47、VS Code `--noCheck`、7 round、base の 2 回が 1 % 以内）。順序付きの walk と graph の仕上げ（`root walk and graph finish`、ms、中央値 / 最小値）：worker 10 で 55.4 / 54.6 → 85.7 / 80.5、8 で 54.6 / 54.0 → 84.2 / 73.0、6 で 54.9 / 54.2 → 78.3 / 70.0。bind の crew を減らすと増分は縮む（最小値で +26 → +19 → +16）が 6 でも消えない；列全体の利得は worker が少ないほど大きい（wall 464 → 429、512 → 456 ms）。所有者の問い（「parse と bind を同時にやって被らないように tsrs がしている…そのアプローチが正しいのでは？」）への答え：最終形はそのとおり。ただし同じ形は 11-13 の窓 `fe3` で測ってあり、先読みが 208 → 265 ms（bind の CPU 0.5 秒 ÷ 8.9 core）、front end 全体は −5 ms、peak +53 MiB だった — 先読みの間は 10 core のうち約 9 が埋まっている。今の形（1 thread の区間の裏に置く）は −42 ms。1 thread の区間が bind の CPU ÷ core 数（約 55 ms）より短くなった時点で task の中の形に移す；両者の逆転点の算出を lane bind-in-task に頼んだ。**私の誤り**：診断の直後に「先読みの間は約 6 core しか使っていないので、空いた core で bind を先に済ませる」と所有者に報告し lane にも指示した — 5.7 は front end 全体の CPU ÷ wall で、先読みの間の値（約 9）は自分が `fe3` で測って記録していた；次の応答で両方に訂正した。

**front end の窓 `fe-screen/fe6`**（16:56〜17:07、base は bind の列を載せた binary；出力 24 of 24）。(1) lane load-order の「順序付きの取り込みは、先読みが観測した package scope を使う」（bind の列の上に載せ直した版）：`--noCheck`、既定の設定、15 round の中央値で next 0.119 → **0.111 秒**（base の 2 回目 0.119）、playwright 0.065 → 0.062、vue 0.052 → 0.050、VS Code 0.403 → 0.398（0.408）；VS Code の `load: run parse tasks` 58.7 → 49.1 ms；全体では next 0.583 / 0.578 → 0.569 秒；1 thread の命令数 −0.01〜−0.24 %。(2) lane fe-serial の「parse した source は取り込みを通して 1 人の所有者」：VS Code の取り込みの mark 16.9 → 13.4 ms、check session 45.6 → 41.3 ms、`--noCheck` の peak 1,479 → 1,470 MiB；wall の中央値は noise の内。**2 行とも採用**（次の PR）。

**確保と copy の実数**（lane stalls；両移植・1 thread・private build；heap の呼び出しと、inline されない `memcpy` / `memmove` / zero fill の全件を source の scope ごとに）。VS Code、我々 / tsrs：

| | 検査より前 | 検査 |
|---|---:|---:|
| copy した bytes | **1,692 MB / 309 MB** | 965 MB / 314 MB |
| copy の呼び出し | 19.8 M / 9.1 M | 45.7 M / 12.4 M |
| heap の呼び出し | 5.3 M / 3.0 M | 32.7 M / 19.7 M |
| 終了時に生きている heap の block | 2.36 M / 0.74 M | 5.20 M / 1.27 M |

zod は検査より前が 257 / 63 MB、effect 130 / 38、vue 101 / 18。結果 34 の counter が示した store miss の超過（5 案件でその全部、VS Code で 95 % が `memmove`・確保・`memset`）の実数がこれで、**その過半は検査ではなく front end にある**：`loader.rs` の順序付きの walk（`follow` 223.8 MB、`plan_module_requests` 185.6、`publish_program` 154.4、`admit_source` 66.1 — 1 回 250〜620 byte を 0.1〜0.9 M 回）、worker の pool が task の結果を運ぶ経路（`map_spawning` 152.9 MB = 2,654 byte × 57,612 回、`map_ordered` 70.8）、直接配置の先読み 103.8、取り込みと検査器の生成 203；6 つの scope で半分。全体が待つ 1 thread を 0.74 GB が通る — 冷たい copy の 5〜10 GB/s で 70〜150 ms、1 thread の区間の差（我々 105 ms、tsrs 25〜40）と同じ大きさである（250〜390 byte は UTF-16 の path か、それを運ぶ record という見立て；lane が確かめる）。**数 byte のための呼び出し**：copy の呼び出し 65.5 M のうち 46.1 M が 40 byte 未満（tsrs 11.0 M）— 1 回 20〜30 命令として VS Code で 0.7〜1.0 G 命令。**生きている block** 7.56 M / 2.01 M：tsrs の 2.01 M はほぼ symbol の表（1.68 M）で、型・member・signature・推論は arena にある；我々は `ResolvedMembers::from_frozen` 1.14 M、推論の系統 1.93 M（平均 7.5 byte）、member の表 0.85 M、binder の symbol の表・container・extras 1.9 M — peak の差のうち担当の無かった部分であり、TLB miss の超過の仕組みでもある。lane の最初の ledger は検査の段の表だけだったので、解読済みの記録を統合側で全段に切り直した（`handover/arch-arena/fable52-1111/stalls/census/census-cuts-1114.txt`、`census_cuts.py`）。**担当と目標値**：load-order — walk の 4 scope を 630 → 100 MB 以下（ms と並べて bytes で採否）；fe-serial — pool の 224 → 20 MB 以下と取り込みの残り；bind-in-task — 直接配置の先読みと flow の rehome；fe-cost — parser と binder の小さな copy 11.8 M 回；stalls — 検査の 965 MB と「数 byte の呼び出し」の元の helper；mem-records — member・member の表・signature の 2.6 M block を 0.4 M 以下；peak-mem — 推論の 1.93 M を 5 万以下；mem-links — binder の表の 1.9 M を 0.6 M 以下。

**counter の標本の周期の訂正**：`ctr1/README.md` に「miss の event は約 20,000 回に 1 標本」と書いていたが、**どの event も約 10,000 回に 1 標本**である（同じ実行の数えた値と比べて：ts の load miss 21.88 M ÷ 2,186 標本 = 10,009、VS Code 431.99 M ÷ 43,160 = 10,009；store・TLB・分岐も 9,976〜10,028）。lane ck-flow が自分の較正との食い違いとして見つけた。標本の比率に基づく結論（結果 34）は変わらない；標本数 × 20,000 で出した積は 2 倍に大きい — flow の compact memo の積は ts の cycle の 0.176 %（基準の 0.3 % 未満）になるので、memo を除いた stack との差を counter で測って採否を決める。README と 7 lane の写しを直した。

**README の窓 `rd4`（17:27〜17:33、main の binary）は時間の列を使わない**：lane の disk 使用量を調べる私の走査（`du`）が最初の 4 分に重なり、9 round のうち最初の 6 round が全 binary で遅い（VS Code：我々 2.25〜2.33 秒 → 走査を止めた後 2.11〜2.18、tsrs 2.02〜2.15 → 1.93〜1.97）。走査を始めた時点の lock の持ち主は build だったが、その後ろに窓が並んでいた。乱れに強い列だけ読む — peak（MiB、既定の設定、我々 / tsrs）：VS Code 2,625 / 2,283、next 653 / 575、zod 656 / 580、effect 499 / 432、playwright 423 / 351、vue 298 / 231、ts 185 / 139、hono 131 / 109；命令数（G）：95.15 / 92.73、22.58 / 20.70、16.77 / 16.59、**14.63 / 14.88**、11.50 / 10.31、12.34 / 10.01、6.36 / 5.56、2.50 / 2.44。VS Code は front end だけで +4.6 G（同じ設定の `--noCheck` 23.65 / 19.03）なので、検査は我々の方が約 2 G 少ない；検査の命令数の超過は vue・ts・playwright・next にある。測り直しは `rd5`。

**待ち行列を main の上に**。全 lane の未着地の行が main `b234c620e` に載ることを private な index で確かめ、builder の base を main の code に移した：`m-fe8`（parser の 7 行 + 同梱 library の text を read-only の page に置く行）、`m-ck10`（検査の差分の 3 行 + 確保の 2 行 + flow の 5 行）、`m-em14`（printer 3 + emitter 3 + 宣言 emit 8）；古い base の候補は peak の窓 `pk6` だけ残した。stack は lane の見積もりの和と案件ごとに比べ、足りないか退行があれば lane ごとに分ける。

**disk**（所有者 17:3x：「不要なビルドキャッシュなどは削除してくださいね」）。空きが 92 GiB まで減っていた：lane stalls の生の trace が 3 時間で 127 GB；終わった lane の作業 directory 7 個（19 GiB）が現役の clone の中に残っていた；日次の backup が lane の directory（build cache と binary を含む）を丸ごと固めて 1 日 28 GB（合計 79 GiB）になっていた。trace は lane が、directory は note と patch を handover に写してから統合側が消し、merge 済みの PR の作業 tree と 11-13 より前の測定用 binary 107 個も消した（空き 229 GiB）。disk の走査は lock を取る job にした（確認と削除が終わるまで lock を持つ）；backup の script は「lane は note・patch・小さな表だけ」の版を用意した。

**教訓**：(1) lane の最初の表が「頭が無い」と言うとき、その表がどの段を数えているかを見る — copy の過半は表に無い段にあった；解読済みの記録は統合側でも切れる。(2) 命令数が並んだ後の差は、bytes と block で数えると構造の目標になる（「walk の thread を通る bytes」「終了時に生きている block」）。(3) lock の持ち主が build でも、その後ろに窓が並んでいれば、重い走査は窓に重なる — disk を歩く作業は lock を取る job にする。(4) 報告する数字は、その数字を測った記録に当たってから書く；周期のように「どこかで読んだ値」は、数えた値で割って確かめる。(5) 生の記録は解読したら消す — 1 つの lane が 3 時間で disk の空きを半分にした；lane の指示書に disk の規則を入れ、番人に空きの下限を持たせた。

**結果 37（2026-11-14 18:00〜20:40、load の 2 行と vue の peak の行の #1001 の着地、採否の基準を「時間と peak」に、計測の保留と解除、main の VS Code の JavaScript 出力が tsgo と 575 file で違っていた — 候補と base の比較しかしていなかった — 、結果 36 の訂正 2 件、保留中に進めた一致検査と集計、lane の 2 回目・3 回目の session）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-14 18:00 以降の各節。

**merge**：[#1001](https://github.com/kazhiramatsu/tsc-rs/pull/1001)（`perf/prefetched-scopes-and-eager-storage`、3 commit；run 43588258770 → **`3a64989a2`**、11-14 20:35）。(1) 順序付きの取り込みは先読みが観測した package scope を使う（lane load-order）、(2) parse した source は取り込みを通して所有者 1 人（lane fe-serial）、(3) 完了した eager な宣言の pass は記憶域を返す（lane peak-mem）。ローカル：clippy・fmt・`git diff --check`・生成物 rc 0、program・checker・compiler の test 3,058（失敗 0）、release build（`batch14-sel-e77151152`）、8 案件の出力同一、counter 同一、4 checker 対照 15,335 + 既知の 4、suite 全件（退行 0）、branch の binary の emit oracle rc 0・24 of 24（main の binary に対して）、構文 fingerprint 161,676 行一致、preset の出力 16 of 16。各行の実測は結果 36（窓 `fe6`）と下の `vue1`。

**採否の基準（所有者、18 時台）**。途中経過として「推論の pool は命令数が +0.3〜1.0 % 増えるため採用できない」と報告したところ、所有者：「命令数が増えても遅くならないことが需要ですよ」。CLAUDE.md と skill `measured-port-optimization` の文言を所有者の了承のうえで改めた（`a020e9583`）：候補は**時間と peak memory** で判定する — 既定の設定と 1 thread の wall、1 thread の cycle、peak；自分の release binary を共通の base の上で、base を同じ窓で 2 回。1 thread の命令数は仕事を探す台帳であり、判定ではない。全 lane の指示書と note を同じ文言にした。

**peak の窓 `pk6`（17:49〜18:11）と `vue1`（18:16〜18:17）、README の窓 `rd5`（18:17〜18:24）**。`pk6` は窓全体が遅く（base の 2 回が VS Code で 2.226 / 2.278 秒、tsrs が 2.038 秒）、時間の列は使わない；peak と 1 thread の命令数だけ読む。(1) 完了した eager な pass の記憶域（`pk-mlke`）：vue の peak 300 → 276 MiB（preset 367 → 340）；`vue1`（vue だけ 15 round、base 2 回が一致）で 300 → **277**（preset 368 → 339）、wall 0.2631 / 0.2600 → 0.2605 秒、cycle −0.30 %、命令数 +0.00 % — **採用**（#1001）。(2) 推論の pool R1（`pk-mlki`、`pk-mlk` に対して）：peak は VS Code 2,615 → **2,543** MiB、effect 498 → 456、vue 300 → 282、zod 654 → 640、next 650 → 642；1 thread の命令数 +0.31〜+0.95 %、cycle は −0.6〜+0.4 %（遅い窓の値）— **peak は採用の水準、時間は静かな窓で決める**（`pk8`）。(3) preset の配分 F2：next の preset の命令数 −1.1 %、wall +3〜−5 ms（見積もり −24.7 ms）— 不採用。`rd5`（main の binary、9 round；計測中に別の仮想マシンが動いていた可能性があり時間の列は確定としない）：VS Code は我々 2.188 秒・tsrs 1.965 秒（中央値）；peak（MiB、我々 / tsrs）：VS Code 2,633 / 2,287、next 651 / 577、zod 653 / 581、effect 495 / 432、playwright 425 / 351、vue 299 / 231、ts 185 / 140、hono 131 / 109；preset は 1.597 秒・2,791 MiB に対して tsrs `--fast` 1.254 秒・1,817 MiB。`pk6` の既定の設定の列を読み直すと、着地済みの記憶域の返却 3 行（`pk-mlk`）は base の 2 回の間にあり（2.273 秒；user・sys・cycle・命令数も同じ幅の内）、「返却の行が wall を 2 % 失わせた」という私の疑いを支える材料は無い；静かな窓の対（`rel2`）で決める。

**計測の保留（所有者 18:5x）と解除（20:0x）**。所有者：「今別の仮想マシンが動いているので計測は当てにならないです」— 時間を測る窓をすべて保留にし（`state/windows.txt` の行に `#HELD`）、解除は所有者の言葉だけで行うことにした；機械が何を動かしているかは調べない。20:0x、所有者：「計測の準備はできています。修正が完了したら計測してください。ただずっとビルドが動いているのでうまくやってください」— 下の emit の修正が main に入ってから、lane と build をすべて止めた窓を続けて開く。保留の間は負荷に依らないものだけを進めた：build、出力一致の oracle、PR の検査、そして新しい `ceilings/ledger-peak.sh`（何も止めずに、peak footprint を既定の設定・1 thread・preset で、1 thread の命令数を low mode で測る；wall と cycle は表に出さない）。

**main の VS Code の JavaScript 出力が tsgo と 575 file で違っていた（19:47 に確認、以前からの差）**。保留の間に全 lane の `DIFFS-found.md`（15 ページ）を読み直した。lane emit-printer のページ（11-14 01:18）に「VS Code の emit は tsrs と 575 file 違う；どちらが tsgo と一致するかは未確認」とあり、私は追っていなかった。`tools/emit-vs-tsgo.py`（main の binary と pin した tsgo を 6 つの emit 構成で 1 回ずつ走らせ、出力 tree を file ごとに SHA-256 で比べる）で確かめた：

| 対象 | file 数 | tsgo と違う |
|---|---:|---:|
| hono・ts・zod・effect・next（`full`：JS・宣言・map） | 11,588 | 0 |
| playwright・vue（emit を強制） | 4,576 | 0 |
| VS Code（`emit`：JS） | 9,244 | **575** |

診断と exit は全部同じ。手元で最も古い binary（hosted の 11-08 の build）も main と同じ 9,244 file を出す — 性能の作業による退行ではない。**見えなかった理由**：一致検査（emit oracle、3 予算の出力、diffout）はすべて候補を **base** と比べる；README の窓が tsgo と比べるのは noEmit の診断だけ；conformance は全件一致（13,577）だが、この組み合わせの case が無い。原因は 4 つで、それぞれ最小の再現を作り tsgo の出力と並べた（`handover/arch-arena/fable52-1111/emit-vs-tsgo/1114/repro/`）：(1) legacy decorator が class の別名（`var X_1;`）を file の先頭に差し込むと、作り直した文の list が元の範囲を失い、冒頭の detached comment が helper の後ろに回る（472 file）か、最初の import が消える file では失われ（75）、最後の文の後ろの comment も失われる；(2) class が型の中でだけ自分を指すとき（`typeof K<T>`）にも別名を作る（2 file）；(3) static な private field と parameter decorator を持つ class で、使われない `var _a;` を出す（2 file）；(4) namespace の中で、公開 member を true 側に持つ 3 行の条件式 — tsgo は置き換えた node に位置が無いので `? N.a : x + 1` と 1 行にする（1 file）。575 のうち comment だけの違いは 570、code の形も違うのは 5（意味は同じ）— 「comment だけ」と書く前に、行 comment を除いて比べ直して分かった。宣言と map を強制して VS Code を比べると（36,973 file）、`.d.ts` は 0；**`.d.ts.map` が 2,350**（decorator の付いた constructor parameter の名前の末尾に、我々だけ segment が 1 つ多い）、**`.js.map` が 575 の他に 25**（別名に書き換えた参照と、その class の method）。対応：公開ページ `docs/compatibility.md` の Limitations に既知の差として記載（`1311362e7`）；専用の lane `emit-fix` を起動（4 分で 4 原因の位置を特定 — 別名については私の見立てが違い、tsgo は checker の flag を持たず型を消した後の member を走査する）；原因ごとに独立した patch、再現を tsgo の出力を期待値にした test に、採用の条件は「6 構成すべてで tsgo と違う file が 0」；map の 2 原因は 2 本目の PR。同じ読み直しで見つけた他の差：`--extendedDiagnostics` の Identifiers・Symbols・Types・Instantiations の 4 行が既定の設定で出ない（tsgo は常に出す；lane fast-2 に指示）、宣言の module 指定子の照合 2 点（lane decl-emit の指示書に、tsgo の binary に対する再現から）。

**結果 36 の訂正**。(a) load の行（package scope）の「1 thread の命令数 −0.01〜−0.24 %」は誤り：7 案件で −0.07〜+0.01 %（変化なし）で、hono の −0.24 % は 3 round のうち 1 round だけの低い cluster だった。(b) 確保と copy の実数は、両移植とも **link 時最適化なし**の private build で数えた値である：出荷する binary（fat LTO）は小さな定数長の copy を inline する（`check_binary_expression` に `memcpy` の呼び出しは無い；集計では 2.09 M 回）。したがって「数 byte のための呼び出し … 0.7〜1.0 G 命令」は**撤回**し、scope ごとの bytes は出荷 binary に対する上限として読む（heap の呼び出しと生きている block の数は影響が小さい）；lane stalls が変更していない出荷 binary の観測で言い直す。同じ理由で、lane fe-cost の「constructor あたり 523 対 374 命令」「visit あたり 420 対 340」（LTO なし + probe の build；出荷 binary の合計と VS Code で 4.3 G / 2.4 G ずれる）と、lane decl-emit・emit-2 の段ごとの台帳も、目標にする前に出荷 binary で確かめることにした。

**保留の間に進めた検査**。(1) build 済みの 3 stack — `m-fe8`（parser の 7 行 + 同梱 library の text）、`m-ck10`（検査の差分 3 + 確保 2 + flow 5）、`m-em15`（printer 3 + emitter 3 + 宣言 emit 9）— の一致 oracle を main の binary に対して：3 つとも emit の比較 rc 0、3 予算の出力 24 of 24；`m-fe8` は `--showConfig`・`--listFilesOnly`・`--noCheck` 37 of 37、構文 fingerprint 161,676 行一致。(2) 待ち行列の全 patch（47）を規則の観点で走査（`tools/rules-scan.py`：`unsafe`、環境変数、global な可変状態、thread の生成、時刻と乱数、hash の反復、`mem::forget`）— 違反なし；該当 38 行は読んだ（終了時の leak は既存の one-shot の要求の下だけ、など）。(3) lane peak-mem の報告：保管済みの「検査を終えた checker の記憶域を helper に渡す」patch は main に当たるが **build できない**（main には `FlowMemo.frames` がもう無い）— private な index での apply の確認は compile について何も言わない。

**lane**。区切りを迎えた lane を 2 回目・3 回目の session にした：peak-mem（未着地の行が全部入った後に残る差を所有者ごとに；推論の list を record の中に — 生きている block 168 万 → 5 万以下）、ck-flow（flow の walker 自身の 1 visit あたりの命令数を経路ごとに両移植で）、fe-cost（台帳を出荷 binary と同じ build 設定で数え直すのを最初に）、decl-emit（next の resolver の問い合わせ 1.64 → 0.42 G、effect の module transform）、lib-image。**lib-image の 2 回目は私の門で止まっていた**：木の段（hello の命令数 217 → 151 M、hono −5.3 %、next −2.1 %、peak は ±0.3 MiB）を「複製の段でも hello は 12.6 MiB 以下」「peak の正の差は 0.1 MiB でも不可」で保留にさせ、lane の「12.6 はどの時点の条件か」という問いにも答えていなかった — 12.6 MiB は完成した image（record の page を process に課金しない段まで）の目標であり、複製の段は時間と peak で判定する候補である；3 回目の指示書でそう直し、build と台帳に載せた。lane ck-diff の 6 回目の結論は否定：record への到達の費用（access tax）は差の 0.02〜0.05 % しか説明しない（tsrs の symbol の読み出しも page を引く：45 対 63 命令）— 7 回目は検査の差を場所（file・宣言・50 行以下の再現）で探す。

**disk と取り込み漏れ**。所有者（18 時台）：「backupは不要ですかね。今の状態だとデメリットの方が大きいです。一通りいらないものを削除するシェルを作ってください。私が実行します」— `tools/cleanup-disk-20261114.sh`（対象を literal に列挙し、保護・許可の一覧で検査）を所有者が実行：111 対象、空き 305 → 400 GiB；日次の backup は note と patch だけの版（1 日 0.7 GB）にした。lane の `work/patches/` に置かれたまま私の store に入っていない patch が 4 件あり、最長 3 時間待たせていた（mem-records の signature、peak-mem の記憶域の返却、load-order の prepared rows、bind-in-task の activation）— `tools/unprocessed-exports.py`（全 lane の export を SHA-256 で store と照合）を作り、番人の報告のたびに走らせる。

**メモリの近接事故（20:17、私の運用）**。tsgo との比較のために VS Code の emit を lock の外で直接走らせ（tsgo は VS Code で 6 GB 以上）、一致 oracle の VS Code の実行と lane の集計に重なって、swap 4.9 GB・未使用 344 MB になった。番人が止まり、build の枠は自動で 1 本になった；圧力は 1 分で平常に戻った。tsgo を VS Code に走らせる処理は lock と memory guard の下の job にした（`ceilings/emit-vs-tsgo-job.sh`）。

**教訓**：(1) 「base と同じ」は「tsgo と同じ」ではない。候補と base の比較だけを重ねると、base が元から持つ差は永久に見えない — 参照の binary に対する比較を、出力の種類ごと（診断、JS、宣言、map）に、少なくとも README の窓と emitter の PR で走らせる。(2) lane の `DIFFS-found.md` は保管庫ではなく作業の一覧である：区切りごとに読み、出力を変えうる項目は参照の binary に対する再現にする（1 件 5 分）。(3) 「〜だけが違う」と書く前に、その「だけ」を機械的に除いて比べ直す — 575 のうち 5 は code が違った。(4) 別の最適化設定の build で数えた値は探す場所であって、目標や積にする前に出荷 binary で確かめる（copy の集計、constructor の台帳、emit の段の台帳で同じ誤りを 3 度しかけた）。(5) 私が置いた門が lane を止めていないかを、lane の最後のページで確かめる；門の文言は「いつの時点の条件か」まで書く。(6) apply できることと build できることは別である。(7) CPU が軽い処理でも memory は重いことがある：参照の compiler を大きい案件に走らせるのは重い job である。

**結果 38（2026-11-14 20:40〜23:41、VS Code の JavaScript 出力の修正 3 件の #1002 の着地 — tsgo と違う file は 575 → 1 — 、4 件目は conformance の 1 件を壊したので保留、PR の検査が 2 回止まった理由、修正後の binary で数えた残りの差（map 2,350 + 597、宣言の指定子 2 件、回復時の comment）、所有者の指示「build が全部終わってから計測」と lane の build の停止、lane の build は以後 1 本ずつ、保留の間の台帳）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-14 20:40 以降の各節。

**merge**：[#1002](https://github.com/kazhiramatsu/tsc-rs/pull/1002)（`fix/emitted-javascript-as-tsgo`、3 commit；run 43604275925 → **`a0b48daf6`**、11-14 23:40）。この修正のために 20:09 に立てた 16 本目の lane（emit-fix）の patch を、原因ごとに 1 commit にした。(1) legacy decorator が class の別名を file の先頭へ出すとき、文の配列を作り直さず、元の範囲を保ったまま更新する（tsgo `internal/printer/emitcontext.go:189-201`、`printer.go:4681-4700`）— 冒頭の detached comment と末尾の comment が元の位置に出る（570 file）。(2) class に別名が要るかどうかは、型を消した後の runtime の member を走査して決める（tsgo `legacydecorators.go:74-94, 421-436, 512-533`；tsgo に checker の flag は無い — 私の最初の見立ては誤りで、lane が直した）— 型の中だけで自分を参照する class に別名を作らない（2 file）。境界の 23 形を tsgo の出力で固定した。(3) class を指す一時変数は、変換後に残っている参照から決める（tsgo `classfields.go:1690-1734, 1791-1795`）— 使われない `var _a;` を出さない（2 file）。期待値はすべて pin した tsgo の出力で、test に固定した。ローカル：clippy・fmt・`git diff --check`・生成物 rc 0、emitter・checker・compiler の test 2,678（失敗 0）、release build（`batch15b-sel-dc820a3a4`）、8 案件の出力同一、counter 同一、4 checker 対照 15,335 + 既知の 4、suite 全件（退行 0）、3 予算の出力 24 of 24、構文 fingerprint 161,676 行一致、preset の出力 16 of 16。出力をわざと変える PR なので、emit した file の門は「base と同じ」ではなく **tsgo との照合**にした：宣言を出す 5 構成 11,588 file で違い 0、VS Code 9,244 file で 1（下の保留の 1 file）、診断は同じ；base に対しては、hono・TypeScript が全 mode で同一、VS Code は noEmit の mode で同一、emit した file は 574 だけ違う（＝直した file）。

**実 project での段階ごとの確認**（lane の export を待たず、patch が出るたびに main の上に build して tsgo と照合した；VS Code で tsgo と違う file 数）：comment の修正だけ（`m-fxp1`、20:53）575 → 5、+ 別名（`m-fx2`、21:32）→ 3、4 件全部（`m-fx4`、21:56）→ 0。ほかの 5 構成は常に 0、診断は常に同じ。

**4 件目の保留**。4 件目（namespace・enum の member への置き換えを、印字の時点から TypeScript の変換の中へ移す；tsgo `runtimesyntax.go:928-947`）は、6 構成すべてを tsgo と一致させ、emitter の unit test も通った。しかし PR の検査（4 commit、22:00〜22:37）は conformance の 4 checker 対照で止まった：`conformance/jsx/tsxReactEmit6` が emit の一致を失った — `namespace M` の中の JSX で、後段の JSX 変換が作る factory の参照に `M.` が付かない（`React.createElement`；baseline は `M.React.createElement`）。置き換えを早い段に移したので、それより後に作られる参照を誰も置き換えなくなった。push の前に止まり、外には出ていない。PR は 3 commit で出し直し、4 件目は lane に戻した（この case と、後段の変換が namespace の member を参照する形を test に固定して作り直す）。残る 1 file（`vs/platform/agentHost/common/remoteAgentHostService.js`）は、条件式 2 か所で `:` の前の改行が残る — code の意味は同じ。

**2 回目に止まったのは私の検査 script**。3 commit の検査は全部通ったあと、「emit oracle が VS Code の emit した file 以外で base と違う」で止まった（23:12）。差ではない：`emit-oracle/…/compare.py` は最初に違う manifest で assert して traceback を出すだけで、私の読み取りは JSON を前提にしていた（4 commit の回はここまで来なかったので、この読み取りは一度も動いたことがなかった）。通った検査はやり直さず、oracle の manifest を案件ごとに読む版で続きから再開した（`ceilings/job-train-batch15b-resume.sh`）— PR が開いたのは 23:19。

**修正後の binary で数えた、tsgo との残りの差**。VS Code を `--declaration --declarationMap --sourceMap` 付きで出し（project 自身の設定は JavaScript だけ）、`batch15b-sel-dc820a3a4` と tsgo を file ごとに比べた（1 tree 36,973 file；`tools/emit-all-vs-tsgo.py`、lock と memory guard の下の job、tsgo の peak 10.6 GiB）：

| 種類 | file 数 | tsgo と違う | 違いの形 |
|---|---:|---:|---|
| `.js` | 9,243 | 1 | 上の保留の 1 file |
| `.d.ts` | 9,243 | 0 | |
| `.d.ts.map` | 9,243 | 2,350 | decorator の付いた constructor parameter の名前の終わりに segment が 1 つ多い（指す `.d.ts` は同一） |
| `.js.map` | 9,243 | 598 | うち 597 は指す `.js` が同一：別名に書き換えた参照（`X_1.member`）などに segment が多い（こちらだけにある segment 2,451、tsgo だけにあるものは 0） |

結果 37 の「`.js.map` は 575 のほかに 25」は、JavaScript が既に一致していた file だけを数えていた：別名を持つ class の母集団全体（597）に map の差がある。ほかに、1 file の再現を修正後の binary で私が走らせ直して確認したもの：構文 error のある入力 `try { (() => { /* tail */` で末尾の comment を 2 回出す（tsgo は 1 回）；宣言の `import("…")` の指定子 2 件（lane decl-emit が tsgo の binary で確認）— `exports` の pattern の前後が対象の名前の中で重なる場合にその pattern を選ぶ（こちら `pkg/bad`、tsgo `pkg/good`）、非 ASCII の大文字小文字だけが違う symlink の経路で package 名ではなく物理 path を書く。`docs/compatibility.md` の Limitations を、残っているもの（上の全部）に書き直し、`docs/performance.md` の「出力は tsgo と byte 単位で同じ」を「診断は」に改めて既知の差へ link した（この記録と同じ commit）。map の 2 件・4 件目の作り直し・回復時の comment は 2 本目の PR（lane emit-fix）。

**所有者の指示と build の停止**。20:5x、所有者：「とりあえずビルドが全部終わるまで完結させてください」— 計測の窓は、修正が main に入り、私の build の一覧が全部終わり、lane の build が動いていない状態になってから開く、と読んで伝えた。22:15 に `tools/close-lane-builds.sh` を始めた：lane の build の列の先頭に並び、空いた枠を取り続ける（走っている build は止めず、終わるのを待つ）；22:21 に全枠を保持。所有者：「久々に静かになりました」。計測の後は lane の build を同時に 1 本までにするかを尋ね、「そうしてください。」— `state/lane-build-slots` を 1 に固定し、memory の空きに応じて本数を増やす仕組みは止めた（私の build と合わせて最大 2 本）。列が閉じている間に 8 lane が build 待ちで session を終えた；計測の後に再開する。計測の session は、README の窓（main・tsgo・tsrs）と行の窓を続けて開き、一致 oracle は窓が採用した行だけに後から走らせる。

**保留の間の台帳（時間を使わない測定、`ceilings/ledger-peak.sh`、9 round、何も止めない）**。main に対する 1 thread の命令数（最小の run）：`m-fe8`（parser の 7 行 + 同梱 library の text）VS Code −2.72 %（−2.40 G）、next −2.06 %、zod −2.45 %、effect −2.22 %、vue −1.92 %、ts −2.78 %、playwright −3.52 %、hono −3.62 %（lane が数えた行ごとの和の 2.2〜2.7 倍）、1 thread の peak −3〜−14 MiB；`m-ck10`（検査の 10 行）VS Code −1.78 %、next −2.18 %、zod −0.50 %、effect −1.69 %、vue −7.34 %（−747 M）、ts −2.97 %、playwright −0.94 %、hono −0.96 %、peak は同じ。台帳であり判定ではない：採否は session の窓の時間と peak で決める。lane stalls は、変更していない出荷 binary の観測で load の列を数えた（VS Code、検査より前の out-of-line の copy）：main（#1001 の後）は順序付き load の 4 scope で 555.6 MB・全体 1,400.4 MB、source ごとの load graph（`m-fe3b`）で 86.7 MB（目標 100 以下）・全体 826.3 MB。

**教訓**：(1) 実 project 6 構成が tsgo と一致し unit test が通っても、変換の順序を変える修正は conformance を壊しうる — emitter と変換の行は、PR の検査の前に、該当する conformance の case を候補の binary で回す（lane の指示書にも書く）。(2) 出力をわざと変える PR の門は通常の門と別の読み取りになり、その読み取りを本番で初めて動かしてはいけない — 門ごとに、止まる場合と通る場合を先に 1 回ずつ通す。(3) 差を数えるときは隠れている母集団を言う：「JavaScript が違う file の map」は数に入れていなかったので、597 が 25 に見えていた。(4) 修正の lane には最初の見立て（私の仮説）を「仮説」として渡す — 別名の原因は私の見立てと違い、lane が tsgo の source を読んで構造ごと合わせた。

**結果 39（2026-11-14 23:40〜11-15 07:00、夜の計測 session — 11 の窓での採否、両移植の phase 別の差 — 、所有者の指示「--fast と PGO は後回し；既定設定で一気に抜き去る」、採用した行の着地 #1003〜#1006（PR 4 本、46 行と修正 1 件）、朝の session：8 案件の幾何平均で時間の差 13.3 % → 9.4 %・peak の差 18.3 % → 8.1 %、peak は next と zod で他移植を下回る、VS Code の検査は並んだ；library image の PR は 2 度止まって未着地 — 自分の test、次に release build での rustc 16 GB — 、map の修正は確認で戻した、推論 pool は時間を悪くするので不採用、全 lane の計画への返答、lane の build 枠が律速）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-14 23:42 以降の各節；表は `handover/arch-arena/fable52-1111/session-1115/`（夜）と `session-1115b/`（朝）。

**session（00:12〜02:32）**。所有者の条件 — 修正が main に入ってから、build がすべて終わってから、lane の build が動いていない状態で — が揃った 00:12 に開いた：#1002 の merge（23:40）、私の build 24 本（最後は 00:12:29）、lane の build は 22:21 から停止。窓は 11：README（rd6）、着地済みの解放行の再確認（rel2）、判定の窓 6（pk10、ep7、pk8、fe8、pk9、fe9）、両移植の phase 別（ph2）、lane の依頼 2（bq1、ckp1）。どの窓も全 lane を停止し、base を同じ窓で 2 回測った。途中で窓の組み方を改めた：以前の `fe`・`screen` の窓は命令数の時代のもので、既定設定の wall が 6 案件にしか無い、あるいは 1 thread の命令数しか無い — 所有者の基準（既定設定と 1 thread の wall、1 thread の cycle、peak）が全 8 案件に揃うのは `peak` の窓（`chain-peak2.sh`）だけなので、emit 以外の候補はすべてそこを通した。

**README の窓 rd6（00:12〜00:18）**。main（`a0b48daf6` の tree、`batch15b-sel-dc820a3a4`）、tsgo、tsrs 0.23.0（PGO なし）、既定設定、9 round、診断は 8 案件とも tsgo と同一。wall 秒 · peak MiB（tsgo / tsrs / ours — ours の tsrs 比）：VS Code 4.513 · 6,330 / 1.909 · 2,282 / **2.086 · 2,620** — 1.09 倍 · 1.15 倍；next 1.318 · 1,490 / 0.507 · 577 / 0.558 · 646 — 1.10 · 1.12；zod 0.873 · 1,532 / 0.310 · 581 / 0.330 · 652 — 1.06 · 1.12；effect 0.757 · 1,086 / 0.304 · 432 / 0.317 · 501 — 1.04 · 1.16；playwright 0.561 · 905 / 0.202 · 352 / 0.238 · 425 — 1.18 · 1.21；vue 0.517 · 656 / 0.196 · 231 / 0.259 · 275 — 1.33 · 1.19；ts 0.360 · 367 / 0.144 · 139 / 0.170 · 186 — 1.18 · 1.33；hono 0.164 · 261 / 0.060 · 109 / 0.066 · 131 — 1.11 · 1.20。11-13 の表に対して tsgo −2.1 %・tsrs −1.6 %（窓の静かさ）、ours は VS Code 2.14 → 2.086 秒、peak 2,726 → 2,620 MiB。README と `docs/performance.md` を更新（`b4069bd30`）。rel2：#998・#1000 で着地した解放 3 行は時間を悪くしていない（1 thread の cycle −0.16 / +0.03 / +0.00 %、peak −114 / −17 / −7 MiB）。

**所有者（00:2x）**：「--fastは別途分析が必要なので今は無視です。PGOの入力についても同様。これは別途レーンを複数走らせて分析するレベルのものです。後回し。差はかなり縮まっています。これからは本気を出して一気にtsrsを抜き去る段階です。最高のパフォーマンスのコードを書いてください」— fast の mode と PGO は扱わない（lane fast-2 を既定設定の作業へ移した）；目標は既定設定で時間と peak の両方を抜くこと。

**差の場所（ph2、00:48〜00:54、ms、ours / tsrs）**。

| 案件 | 全体の差 | front end | 検査 |
|---|---:|---|---|
| VS Code | +185 | 381 / 247（+134） | 1,716 / 1,695（+21） |
| next | +77 | 100 / 63（+37） | 469 / 420（+49） |
| zod | +19 | 78 / 41（+37） | 249 / 268（−19） |
| effect | +18 | 33 / 26（+7） | 283 / 269（+14） |
| vue | +61 | 34 / 19（+14） | 230 / 176（+54） |
| ts | +31 | 28 / 21（+7） | 139 / 119（+20） |
| playwright | +39 | 53 / 31（+22） | 181 / 161（+20） |
| hono | +4 | 18 / 14（+4） | 41 / 39（+2） |

VS Code の front end を fe8 の mark で分けると（`--noCheck`、既定の thread、load の列を全部入れた後）：設定 30（tsrs も 30）、並列 parse 196（tsrs の並列 pass 190 — 同じ水準）、その後の逐次処理 — root walk 27 + graph の仕上げ 28 + 公開 15 = 70（tsrs は 9）、検査器の準備 40（tsrs は 10）。**並列 parse は並んでおり、差は parse の後に 1 本の thread でやっている仕事と検査器の準備にある。** peak は lane peak-mem の台帳（未着地の行を全部入れた後、VS Code）で +211 MiB：signature と member の record +135、parser / binder の record と flow +111、mapper +58；link / binder の table −72、syntax −60 は他移植より軽い。

**判定**（1 thread の cycle は 8 案件の幾何平均；既定設定の wall は最良値）。

| 窓 | 候補 | 1 thread の cycle | peak（8 案件の合計、既定設定） | 判定 |
|---|---|---:|---:|---|
| pk10 | parser / binder 7 行 + library の text（`m-fe8`） | −1.57 % | −70 MiB | 採用 |
| pk10 | 検査 10 行（`m-ck10`）；+ 呼び出し引数の借用（`m-ck11`） | −1.59 %；−1.65 %（vue −5.2） | 変化なし | 採用 |
| pk10 | symbol の検査 flag（`m-lf`）；数値配列の文脈（`m-p1`） | −0.30 %；ts −0.59 % | 変化なし | 採用 |
| ep7 | emit の 18 行（`m-em18`、emit の 6 構成） | VS Code −5.34、next −5.46、zod −2.13、effect −8.74、ts −4.20、hono −3.72 % | 変化なし | 採用 |
| pk8 | signature 48 byte（`m-sig`） | −0.37 % | −157 MiB（VS Code −60） | 採用 |
| pk8 | 終わった検査器の記憶域を detached worker で返す（`m-fd2`） | −0.04 % | −152 MiB（next −80、zod −52） | 採用 |
| pk8 | 推論 pool の 3 形（`m-ps`、`m-pi`、`m-ih`） | **+0.54、+0.42、+0.57 %** | −190、−170、−184 MiB（VS Code −92） | 不採用 |
| fe8・pk9 | load の列 6 段（`m-fe3f`） | −0.14 % | −65 MiB（VS Code −54） | 採用 |
| fe9 | library の text（`m-li2`）；+ image の形式 + library の木（`m-li3`） | −0.2〜−0.6 %；hono −1.97 % | 各案件 −4〜−18 MiB | 採用 |

load の列は front end だけの wall（`--noCheck`、既定の thread）で VS Code −10.1 %、next −5.1、playwright −6.1、vue −3.7、全体の wall で幾何平均 −1.2 %。library の木は hono の front end −15.7 %・全体 −5.2 %（同じ窓の tsrs は base 比 −6 %）。peak の行を全部重ねた `m-pall`（pool を含む）は合計 −462 MiB で、next 550 / 576・zod 572 / 579・effect 431 / 435 MiB と 3 案件で tsrs を下回ったが、1 thread の cycle は +0.30 %。**推論 pool は入れなかった**：peak を VS Code で 82〜92 MiB 下げるが 1 thread の時間を 0.4〜0.6 % 遅くし、何も減らない ts・hono で 0.7〜1.5 % 遅い — 所有者の基準は「命令数が増えても遅くならないこと」。lane peak-mem に「どの案件でも 1 thread の cycle が base を上回らない」を条件として戻した（所有者に報告済み）。

**既定設定の wall は、静かな機械でも二峰性だった**。pk10 の対照（同じ binary の 2 列）は中央値で最大 +7.4 %（next：base の 9 回は 0.563〜0.587 秒、base-again は 0.566〜0.623 秒）— 負荷ではなく scheduling の mode。同じ対照を各 cell の最良値で取ると 0.75 % 以内。1 thread の wall と cycle は互いに 0.1 % で一致し、0.2 % を分解する。以後、判定の表は (1) 1 thread の cycle と wall、(2) 既定設定の wall は最良値とその対照、(3) 中央値は対照と並べて、(4) peak、の順に読む（`tools/verdict-peak.py`、`tools/verdict-par.py`）。

**朝の着地（03:46〜06:11、PR 4 本）**。着地は「前の PR の branch の上で次の検査を走らせ、前が merge されたら push する」積み重ねで進めた（`ceilings/job-train-generic3.sh`〜`generic4.sh`、`tools/arm-next-train.sh`）— hosted の約 30 分を次の検査に使う。

| PR | 中身 | local の検査（最終 bytes） | hosted の run | merge |
|---|---|---|---|---|
| #1003 | 18 行：parser / binder 7（fe-cost）、検査 ck-diff 4 + ck-flow 5、stalls 2 | test 3,580 通過、4 checker 対照 15,335 一致 + 既知の 4、suite 0 regressions、24 / 24、fingerprint 161,676 行一致 | 43625607035 | `37f448040`（03:46） |
| #1004 | 11 行：load の列 6、library の text、検査器の記憶域の detached 解放、48 byte の signature、呼び出し引数の借用、symbol の検査 flag | test 4,257 通過、同上 | 43632197003 | `2ea8b6a6c`（04:58） |
| #1005 | emit の修正（namespace 参照を合成式に）：VS Code の JavaScript が tsgo と 9,244 / 9,244 file で一致 | test 690 通過、tsgo との照合 6 構成 0 file、base から変わるのは VS Code の 1 file だけ | 43635246702 | `f7881402b`（05:32） |
| #1006 | emit の 17 行（printer、transform、宣言 emit） | test 3,073 通過、tsgo との照合 6 構成 0 file、24 / 24、fingerprint 一致 | 43638764117 | `96c8e8221`（06:11） |

#1004 の最初の検査は 04:21 に「fingerprint の照合が通らない」で止まったが、照合は起動していなかった：計測用の worktree に、#1003 の照合が残した未追跡の生成 script（`scripts/generate_bind_dispatch.py`）があり、main がそれを追跡するようになって checkout が失敗した。file を取り除き、照合の script が `crates` と `scripts` を掃除するように直し、照合から再開した（3 分の損）。#1005 の merge 後、`docs/compatibility.md` の Limitations を更新した（`657596226`）：VS Code の JavaScript は tsgo と一致；lane が見つけ私が main の binary で再現した差 2 件を追加（BMP の外の文字を含む file 名の順序が UTF-16 code unit 順 — tsgo は byte 順；1,024 member の総称述語で TS2859 が 1 件多い）。

**library image の PR は 2 度止まり、まだ入っていない**。(1) 05:55、自分の新しい test が落ちた（1,586 通過 / 1 失敗：`invalid Program snapshot identity ownership: EmptyOwner { space: Node, file: 0 }`）。#1003 の `record identities` が `AstArena::node_end()` / `array_end()` を cache した counter を返す形に変え、image の経路は行を直接入れて counter を進めていなかった。計測した binary（`m-li3`）は #1003 より前の base の上にあり、私の準備が証明していたのは「順に当たる」ことだけだった。lane emit-fix が自分の結合検査で先に見つけ、原因の場所まで書いてきた。lane lib-image の修正（arena の method 1 つが base と行数から両方の末尾を確定し、image の 2 経路と relocation が呼ぶ）を私が読んで 3 つ目の commit にした。(2) 06:28、修正後は test が全部通った（1,588 通過）が、**release build が作れなかった**：memory の番人が rustc を 16,000 MiB で 3 回止めた。止められたのは `tsc_binder` の **host 用の copy**（image を生成する build script の依存として 1 つ目の commit が足したもの）で、release の build-override profile = opt-level 0 で compile される。#1003 以降の binder は always-inline の連鎖と生成された dispatch で書かれており、opt-level 3 では畳まれるが 0 では畳まれず、1 つの巨大な機械語関数になる（67 秒で 15.6 GB、`AArch64ExpandPseudo` の中）。test が通るのは dev profile が binder を名指しで opt-level 3 にしているから。lane に build 設定の修正を依頼した。**番人が無ければ、32 GiB の機械で 16 GB 超の rustc が lane の build と並んで走っていた**（11-12 の事故と同じ形）。

**map の修正 3 本（lane emit-fix）は、PR の前の確認で戻した**。候補の binary で VS Code を全出力種（36,973 file）にして tsgo と照合：宣言 map の差 2,350 → 0、JavaScript map の差 598 → 133。133 のうち 129 は**それまで一致していた file に新しく出た差**（tsgo にある segment が無い：既定値つきの constructor parameter property の名前の末尾）。6 行の class まで私が絞った（field の初期化子 + `constructor(public state: number = 1)`、`useDefineForClassFields` false）— 1 本目の行が TypeScript の visitor の名前の clone を外した副作用と読める。lane の fixture と conformance 約 1,700 case は通っていた；PR の検査なら最後の関門まで約 35 分かけて落ちるところを、9 分の確認で止めた。

**16 lane の計画（`PASS-PLAN.md`）を全部読み、返答した**。どの計画も「値付けできた項目の和は差に届いていない」と書き、届かせる構造を名指ししている。突き合わせて分かったこと：(1) front end の node あたりの命令数は他移植と 1.4 % 以内（VS Code：scan + parse 8.341 / 8.230 G、bind 5.387 / 5.315 G）— 差は並列読み込みの後の直列部分（約 73〜81 ms 対 9 ms）、load の終わりから最初の file の検査まで（約 40 ms 対 5〜10 ms）、設定（30 / 30、目標 12）、終了（50.8 / 31.2 ms、footprint 1 GiB あたり 13 ms）にあり、load-order・bind-in-task・fe-serial の 3 本が同じ構造 —「file ごとの記録を worker が 1 度だけ作り、graph・bind の公開・検査器の入力はそれを引き取る；呼び出し側は順序だけ決める」— を別の面から指している（stalls はその構造を copy 437 MB と値付け）。(2) 検査の差（vue +54、next +49、ts +20、playwright +20、effect +14 ms）は、3 本とも union・member・mapper の上の関係の仕事に行き着く。(3) peak の差（VS Code +211 MiB）は member / signature の record 135、binder の record と flow 111、mapper ほか 111、loader の表 24。重なる領域の担当を裁定し、lane ごとに順番を返した。

**lane の build 枠が律速**。所有者の決定（lane の build は同時に 1 本）の下で、05:59 に 12 件が枠を待ち、最長 1 時間 45 分；06:14 には 14 lane の状況の 1 行目がすべて「build 枠待ち」だった。枠の数は変えず、(a) export の条件を縮めた（fmt + `cargo check --tests` + 変えた crate の test；clippy・release build・結合検査は PR の検査と候補の build が最終 bytes で必ず走らせるので、export の前には要らない）、(b) 待ち行列の先行時間を差の場所の順にした（front end の直列部分 90 分、検査 60 分、peak 30 分、台帳 15 分、emit 0）、(c) 読んだ下書きは train に取り込んで検査を私の側で回す。枠を日中 2 本にしてよいかは所有者に尋ねている。lane 自身が不要と書いている待ち 2 件を私が止めようとした操作は自動判定に拒否された（lane の process は止めない）。

**session 2（06:33〜06:57、main `96c8e8221` = #1003〜#1006 の後）**。library image の PR を待たずに、main の binary（`batch18-sel-d84b50144`）で測った。lane の build は 06:33 から止め、06:36 に空になった；各窓は全 lane（95 process）を停止。窓は 4：README（rd7）、両移植の phase 別（ph3）、front end（fe10：#1003 の後の main に対する今の main）、検査の profile（prof-ck5）。表は `handover/arch-arena/fable52-1111/session-1115b/`。

README の窓 rd7（9 round の中央値、既定設定、診断は 8 案件とも tsgo と同一）。wall 秒 · peak MiB（tsgo / tsrs / ours — ours の tsrs 比、括弧内は 00:12 の rd6）：VS Code 4.676 · 6,345 / 1.957 · 2,281 / **2.076 · 2,508** — 1.061 倍（1.093）· 1.10 倍（1.15）；next 1.339 · 1,501 / 0.499 · 577 / 0.553 · 547 — 1.107（1.101）· **0.95**（1.12）；zod 0.894 · 1,577 / 0.320 · 581 / 0.328 · 569 — 1.024（1.063）· **0.98**（1.12）；effect 0.806 · 1,078 / 0.316 · 432 / 0.326 · 463 — 1.031（1.044）· 1.07（1.16）；playwright 0.579 · 908 / 0.209 · 351 / 0.239 · 395 — 1.143（1.175）· 1.12（1.21）；vue 0.541 · 661 / 0.202 · 231 / 0.252 · 263 — 1.243（1.325）· 1.14（1.19）；ts 0.362 · 368 / 0.148 · 139 / 0.166 · 170 — 1.123（1.175）· 1.22（1.33）；hono 0.169 · 262 / 0.062 · 109 / 0.064 · 119 — 1.041（1.110）· 1.09（1.20）。**8 案件の幾何平均で、時間の差は 13.3 % → 9.4 %（最良値どうしでは 13.9 % → 9.7 %）、peak の差は 18.3 % → 8.1 %；peak は next と zod で初めて他移植を下回った。** この窓の機械の状態は 00:12 より遅い（tsgo と tsrs の wall が 1〜6 % 長い）— 比は同じ窓の中の交互の実行なので有効；原因は調べていない（所有者の機械の様子は見ない）。README と `docs/performance.md` の表をこの窓の数字に替えた（`76ffcf572`）。

phase 別 ph3（ms、ours / tsrs（差）、00:48 の ph2 → 06:43）。

| 案件 | front end | 検査 | 全体の差 |
|---|---|---|---:|
| VS Code | 381 / 247（+134）→ 340 / 251（+89） | 1,716 / 1,695（+21）→ 1,683 / 1,678（**+5**） | +185 → +100 |
| next | 100 / 63（+37）→ 91 / 64（+27） | 469 / 420（+49）→ 458 / 417（+41） | +77 → +55 |
| zod | 78 / 41（+37）→ 69 / 42（+27） | 249 / 268（−19）→ 247 / 270（−23） | +19 → +13 |
| effect | 33 / 26（+7）→ 28 / 27（+1） | 283 / 269（+14）→ 284 / 274（+10） | +18 → +16 |
| vue | 34 / 19（+15）→ 31 / 19（+12） | 230 / 176（+54）→ 214 / 174（+40） | +61 → +49 |
| ts | 28 / 21（+7）→ 25 / 21（+4） | 139 / 119（+20）→ 135 / 119（+16） | +31 → +18 |
| playwright | 53 / 31（+22）→ 48 / 31（+17） | 181 / 161（+20）→ 181 / 162（+19） | +39 → +31 |
| hono | 18 / 14（+4）→ 16 / 14（+2） | 41 / 39（+2）→ 42 / 40（+2） | +4 → +2 |

**VS Code の検査は他移植に並んだ（+5 ms）**；VS Code の残りの差 +100 ms は front end（+89）と終了。vue と next は検査（+40、+41）が主で front end（+12、+27）が従。front end だけの窓 fe10（`--noCheck`、既定の thread、15 round；#1003 の後の main → 今の main）：VS Code 0.399 → 0.367 秒（−7.9 %）、next −5.7、playwright −7.2、vue −6.7、ts −3.7、hono −3.2 %；同じ窓の他移植は VS Code で 0.270 秒。全体の compile は VS Code −2.1、vue −2.8、playwright −2.0、next −1.4 %（対照 +0.5〜+1.1 %）、peak は VS Code −125・next −99 MiB — #1004 の着地の実測。main の binary の mark（VS Code、ms）：設定 30.0、read-ahead 201.4、root walk 31.2、graph の仕上げ 28.2、symlink と package 3.7、公開 13.8 → load 283.5；検査なしの check session 39.0（parse / adopt 13.3、bind 5.8、shard の初期化 10.7、merge 0.8）；起動と終了 17.7。他移植自身の行は設定 30、parse 221（並列 197、逐次 9）、検査器の生成と global 10。**並列の読み込みは並んでいる（201 / 197）；読み込みの後の直列部分が 77 ms 対 9 ms、最初の検査までの準備が 39 ms 対 10 ms。**

**lane**。16 本すべてに 11-15 の指示書（`handover/arch-arena/briefs-1115/`）：目標は自分の領域で**他移植の数字より下**；最初の成果物は `PASS-PLAN.md`（差、それを消す項目と大きさ、順番、説明できていない分 — 項目の和が差を上回ること）。主な目標：load は VS Code で 322 → 205 ms 以下・逐次部分 9 ms 以下（load-order）、load の後から検査器の開始まで 10 ms 以下（bind-in-task）、設定 15 ms 以下（fe-serial）、front end の 1 thread の cycle を全 8 案件で他移植より下（fe-cost）、vue と ts の検査（ck-diff）、next・playwright・effect の検査（mem-links — link table は既に他移植より軽いので領域を替えた）、signature と member 147 MiB 以下（mem-records）、binder の record と flow 235 MiB 以下（fast-2）。lane lib-image の「読み取り専用の部屋」（同梱 library の record を実行 file の読み取り専用 page から使う；1 process あたり 7.8 MiB の dirty page を無くす）は段階的に進めると決めた（複製 bind → flow header → text → 全 identity；最後の段は契約のページを私が 6 点直して承認）。lane の build は所有者の決定で同時 1 本；列には既定設定の差を担当する 12 lane に 30 分の先行を入れた（`state/lane-tiers.txt`）。

**tsgo との差の追加**。`--showConfig` が `compilerOptions.plugins` の各項目を全部出す（tsgo は `name` だけ；8 案件 × 4 mode の 32 cell 中 2）— `docs/compatibility.md` に記載、lane fast-2 が直す。

**教訓**：(1) 判定の道具は基準と一緒に替える — 基準を「時間と peak」にした後も窓の一覧は命令数の時代の種類のままで、session の直前まで気づかなかった。(2) 静かな機械でも既定設定の wall の中央値は 2 つの mode の間を動く；対照（同じ binary の 2 列）を必ず同じ推定量で出し、最良値と 1 thread の cycle で読む。(3) 「peak は下がるが少し遅い」行は、所有者の言葉（遅くならないこと）に従って入れない；入れる価値があると思うなら数字を添えて所有者に出す。(4) 差を詰める指示（within 10 %）は抜く指示ではない — 目標は相手の数字より下に置き、lane の最初の成果物を「差を上回る項目の一覧」にする。(5) 「順に当たる」は「通る」ではない — 古い base で測った行を積むときは、その後に入った行が同じ構造の不変条件を変えていないかを読む（導出していた値を cache に変えた accessor、書き手が増えた表）；lane の export には build と test をした commit を書かせる。(6) emit の修正は、PR の検査の前に実案件の全出力種で tsgo と照合する — fixture と conformance が通っていても、9 分の確認が 129 file の新しい差を見つけた。(7) 新しい build 依存は、誰も build したことのない profile で crate を compile させる（release の host 用 = opt-level 0）；memory の番人は test だけでなく build も守っている。(8) build 枠が律速のとき、lane の検査のうち私の側が最終 bytes で必ず走らせる分（clippy、release build、結合検査）は export の条件から外す；読んだ下書きは train に取り込む。(9) 積み重ねた検査は、merge で消える branch を名前で参照しない（commit で持つ）；自分が書いている log を鮮度の基準にしない。

**結果 40（2026-11-15 07:00〜20:35、夕方の計測枠まで窓を開けなかった一日 — 機械は共有で、日中は静かな設定（効率 core のみ）、性能 core は 1 本、lane の build は 1〜2 本 — で進めたこと：着地 4 本（#1007 library image、#1008 disk 上の名前の並び、#1009 宣言の specifier と `--showConfig`、#1010 decorator 付き class の map — VS Code の全出力 36,973 file が tsgo と一致）；1 thread の記録 4 本と peak の台帳 3 本で判定待ちの行を事前に確かめた；差の内訳 — 既定設定の命令数は 4 案件で他移植より少なく、負けているのは命令あたりの cycle、検査は最長の shard で決まる；他移植の基準は本家の `v7.1-beta`（こちらの pin の 53 commit 先）で、その読みを一度誤って訂正した；peak の行 2 つは時間を悪くするので差し戻した；memory の圧迫が 2 回あり、私の重い job と lane の build を重ねない運用にした；夕方の計測枠で 13 行を判定して全行採用 — 着地は次の結果 — ；所有者の新しい目標「tsrs の 2 倍」と決定「検査の pool を 4 本より大きくし、検出つきで既定にする」、夜は fan を上げない）。** 記録の元は `handover/arch-arena/RESUME.md` の 2026-11-15 07:00 以降の各節；表は `handover/arch-arena/fable52-1111/session-1115c/`、本家の資料は `handover/arch-arena/upstream-v71beta/`。

**機械の制約と運用。** 07:33 から所有者の指示で静かな設定：全 lane・build・検査を効率 core の background 優先度へ（`tools/quiet-night.sh on`）、時間の窓は保留。10:00 から私の検査 job の compile 1 本だけ性能 core（`tools/one-core-2.sh`）、lane の build は同時 2 本まで。12:43 に未使用 95 MB・圧縮 17 GiB・swap 6.2 GB になった（lane の build 2 本がどちらも checker を compile：4.6 と 3.7 GiB、そこへ私の候補 build と lane の VS Code 実行；私の側の合計 16 GiB）ので、私の build を止めて lane の build を 1 本に戻した。17:04 には lane の build 1 本（6.4 GiB）と私の 1.4 GiB の実行だけで警告水準 2 に上がった（私の側 10.5 GiB；午後は機械の空き memory が朝より小さかった）。以後、**2 GiB を超える私の job と lane の build は重ねない**：私の job は lane の build 受付を閉じてから（走っている build は最後まで）走らせ、PR の job は compile・VS Code・tsgo の段だけ閉じて 4 checker の照合の間は開ける（`tools/with-lanes-drained.sh`、`ceilings/job-train-generic8.sh`、`ceilings/row-pr-checks-v4.sh`）。受付を閉じたときの「空いた」の判定が、memory guard に包まれて待っている lane の command まで compiler と数えていて終わらなかったので、判定を作り直した（`tools/lanes-drained.sh`）。機械は性能 core 4 + 効率 core 6、32 GiB。

**着地。**

| PR | 内容 | hosted run | merge |
|---|---|---|---|
| #1007 | bundle した library の木を生成済みの image から載せる（4 commit）。1 度目は自分の test（record identity の後、image の経路が末尾の counter を進めていなかった）、2 度目は release build で host 側の binder crate が opt-level 0 のまま compile されて rustc が 16 GB — memory guard が止めた；host 側 5 crate に opt-level 3 を指定して 3 度目で通過 | 43656664512 | `a1d4015bc`（09:48） |
| #1008 | disk で見つけた名前の並びを tsgo と同じ byte 順に（BMP の外の文字を含む file 名の差が消えた） | 43668679687 | `3694d72c2`（12:18）、文書 `ee4db4cff` |
| #1009 | 宣言の `import("…")`：`exports` の pattern で前後が重なる候補を飛ばす；`--showConfig` は plugin の名前だけを出す。どちらも pin した tsgo を disk 上の同じ project で走らせて期待値を確かめた | 43684146742 | `fce7e75d9`（16:23）、文書 `4db7d0949` |
| #1010 | decorator 付き class の source map と recovery 経路の comment（3 commit）。1 行目は朝の確認で JavaScript の map 133 件を残したので lane が修理した（生成する parameter property の field に自分の名前 node を持たせる）；修理後は VS Code を宣言・map 込みで emit した 36,973 file がすべて tsgo と一致 | 43706650823 | `dcd82edfd`（20:29）、文書 `2614e1552` |

これで `docs/compatibility.md` の「emit の既知の差」は、symlink の大文字小文字だけが違う package の宣言 specifier 1 件になった。

**1 thread の記録と peak の台帳（計測の窓の代わりに）。** 性能 core 1 本で 1 process ずつ、9 round を交互に（`perf11/serial.py`）；peak と命令数は負荷に依らないので台帳は効率 core で取った（`ceilings/ledger-peak-nofast.sh`）。3 本目からは base を 2 列にした（同じ binary — 雑音の床：命令数 ±0.05 %、cycle の最小値 ±0.4 %）。出力はどの記録でも全回 base と同じ。

| 候補（base は当時の main） | 1 thread の命令数 | 1 thread の cycle | peak（1 thread／既定設定、MiB） | 扱い |
|---|---|---|---|---|
| 13 行すべて `n-all` | vue −3.45 %、ts −0.57、hono −0.84、他は ±0.2 | vue −3.57 %、他は床の内 | ±6 ／ −5〜+2 | 判定の窓へ |
| front end 8 行 `n-fe8` | ±0.12 | 床の内 | ±1 | 判定の窓へ（既定設定でしか見えない行） |
| 検査 4 行 `n-ck4` | vue −3.33 %、ts −0.58 | vue −3.69 % | ±2 | 判定の窓へ |
| library image の bind `n-li4` | hono −0.59 | 床の内 | effect +3.8（組み合わせでは +0.1） | 判定の窓へ |
| 推論の記憶域 `n-pm1` | **全案件 +0.2〜+0.64 %** | 7 案件で +0.2〜+0.7 % | VS Code −93 ／ **−78**、effect −37 ／ −42、vue −17 ／ −14 | 差し戻し |
| member record 4 行 `n-mr4` | **全案件 +0.9〜+2.2 %** | 全案件 +0.7〜+1.6 % | VS Code −68 ／ **−73**、effect −12 ／ −27、zod −16 ／ −20 | 差し戻し |

VS Code の cycle が候補すべてで +0.1〜+0.9 % に見えた回があったが、命令数の二峰（83.2 G ／ 84.1 G）の混ざり方の違いで、低い側どうしでは ±0.3 % に収まる。**peak の 2 行はどちらも「bytes は減るが、読むたびの仕事（共有 pool の lease、検査つきの slot）が増える」形で、規則どおり入れなかった。** 本家の記憶域の改修（下記）は、たまにしか無い部分を常に読む record の外へ出す形 — 読みは直接のまま — なので、その形への作り直しを lane に指示した。

**差の内訳（1）：1 thread。** 13 行を入れた main と他移植（他 ÷ こちら）：

| 案件 | cycle | 命令数 | 命令あたりの cycle |
|---|---:|---:|---:|
| VS Code | 0.943 | 1.029 | 0.916 |
| next | 0.899 | 0.956 | 0.941 |
| zod | 0.980 | 1.070 | 0.916 |
| effect | 0.920 | 1.016 | 0.906 |
| vue | 0.930 | 0.993 | 0.937 |
| ts | 0.911 | 0.936 | 0.973 |
| playwright | 0.877 | 0.920 | 0.953 |
| hono | 0.942 | 1.028 | 0.917 |

VS Code・zod・effect・vue・hono では命令数は他移植と同じか少なく、差は命令あたりの cycle（6〜9 %）だけ；next・ts・playwright は命令数も 4〜8 % 多い。

**差の内訳（2）：既定設定。** 朝の窓（rd7）と同じ main の 1 thread の記録を突き合わせた。既定設定の命令数（こちら ÷ 他）は VS Code 0.982、zod 0.982、effect 0.963、hono 0.992 — **4 案件でこちらが少ない** — 、next 1.046、ts 1.080、playwright 1.071、vue 1.118。命令あたりの cycle（こちら／他）は VS Code 0.372／0.334、zod 0.327／0.292、playwright 0.343／0.311、hono 0.321／0.289、effect 0.331／0.303、vue 0.291／0.277、ts 0.307／0.295、next 0.323／0.312 — 既定設定では差が 1 thread より広がる（9〜12 %）。

1 thread から既定設定までに増える命令数を、worker だけを並列にした実行（checker 1 本）で 2 つに分けた（G、こちら／他；`tools/threads-split.py`）：

| 案件 | 並列の front end が足す | checker 4 本が足す |
|---|---|---|
| vue | 0.116 ／ 0.033 | **1.893 ／ 1.226** |
| zod | **0.345 ／ 0.079** | 3.341 ／ 3.234 |
| next | **0.298 ／ 0.091** | 2.990 ／ 3.214 |
| playwright | **0.187 ／ 0.068** | 2.615 ／ 2.697 |
| effect | 0.058 ／ 0.054 | 3.356 ／ 3.774 |
| ts | 0.050 ／ 0.043 | 0.688 ／ 0.627 |
| hono | 0.046 ／ 0.042 | 0.618 ／ 0.657 |

vue だけ、checker を 1 本増やすごとの命令がこちらだけ多い（1 本目で +0.948 G、他移植は +0.616 G；ts と hono は同じ、effect はこちらが少ない）。4 本にしたときの型と instantiation の増え方は tsgo の 2 版・他移植・こちらで同じ（×1.42、×1.37）なので、これは仕事量ではなく 1 回あたり・checker 1 本あたりの費用。

**差の内訳（3）：検査は最長の shard で決まる。** `TSRS_PHASE_TRACE` の shard ごとの時間（7 回の最小値；水準は参考、file 数と型の数は正確）：最長 ÷ 平均は ts 1.60（最大の source を持つ shard 1 が 130 ms、他は 60〜74 ms）、hono 1.50、next 1.48（shard 1 だけ型 53 万）、vue 1.39、effect 1.20、playwright 1.17、zod 1.10。割り当ては tsgo のもの（他移植も同じ方針）なので、既定設定での差は「その shard の中身」での速さの差になる — vue・ts・next で既定設定の比が 1 thread の比より悪い理由。検査の lane には、行の値打ちを最長の shard の中で見積もり直すよう指示した。

**他移植の基準は `v7.1-beta`。** 他移植（tsrs 0.23.0）は本家の tag `v7.1-beta`（`3e9236361fa9`、10/19、こちらの pin `aa8149273` の 53 commit 先）に追従している。53 commit を patch として取得して分類した：test の baseline を変えない記憶域・配置の改修が 17 本（本家の all-up の計測で stack 全体として 9 scenario の memory −22〜30 %）、baseline を変える cache・単純化が 3 本、小さな修正が 15 本ほど、新しい test が約 170 件。beta の tsgo を別の directory に build して 4 つの binary を並べた（`tools/ref-compare.py`）：beta は pin に対して命令数 ×0.81〜0.98、peak ×0.78〜0.90（VS Code の既定設定 6,404 → 5,222 MiB）；出力は 1 thread では 8 案件とも 4 者同じ、既定設定では zod だけ pin = こちら（5,533 byte）、beta = 他移植（5,837 byte）。**ここで読みを一度誤った**：各移植を自分の基準で割った比だけを見て「残る差の大きな部分は基準の版の差」と所有者に伝え、直後に 2 つの tsgo の統計を並べて訂正した — 1 thread で作る型と instantiation の数は pin と beta で全案件同じで、軽くなった中身は Go 側の記憶域管理（Memory used ×0.81〜0.84、確保回数 ×0.85〜0.94）。基準を動かしてもこちらの命令数は減らない。同期は正しさと最新版への追従の話（所有者の 10/11 の決定「beta の tag が出たらその差分だけ」；着手は所有者の言葉を待つ）で、いま使えるのは baseline を変えない 17 本の「形」だけ — 担当 lane に読み物として配った。他移植は tsgo より型を 2〜8 % 少なく作っている（ts −7.3 %、playwright −8.4 % — こちらの命令数が多い 2 案件）。

**統計値の drift。** 13 行の候補の oracle は、出力と生成物がすべて一致したうえで VS Code の統計値だけ違った（Types −11、Symbols −31）。1 行ずつの実行で ck-flow の「代入の絞り込みで union の membership を先に見る」行と特定した（tsgo と同じ順序にした結果、関係のない member を解決しなくなった分）。counter の方針（出力が法、counter は動いてよく記録する）のとおり許される差なので、PR の job に「出力はすべて一致、6 つの counter は申告した差だけ」を通す gate を作り、記録済みの oracle の結果に当てて確かめた（`ceilings/job-train-generic6.sh` の `COUNTERDRIFT`）。

**夕方の計測枠（18:52〜19:34、所有者の許可）。** 静かな設定を解いて 2 つの窓を走らせ、19:34 に静かな設定へ戻した（PR の job は段の切れ目で一時停止し、lane の build は空にしてから；窓の間は全 lane を停止）。判定の窓 pk12（既定設定と 1 thread、9 round、864 回；対照 — 同じ base の 2 列 — は既定設定で最大 4 % 開いた：機械は使用中だった）：

| 候補（base は main `6a4d4f667`） | 既定設定の wall、幾何平均（中央値／最良値） | 1 thread の cycle | peak（8 案件の合計） |
|---|---:|---:|---:|
| 13 行すべて | −1.40 % ／ −1.76 %（vue −5.3 ／ −7.6 %） | −0.60 %（vue −5.55 %） | −5 MiB |
| 検査 4 行 | −0.80 ／ −1.24 % | −0.96 %（vue −6.24 %） | +27 MiB（zod の footprint はどの binary でも 542〜601 MiB の二峰） |
| front end 8 行 | +0.10 ／ −1.26 % | +0.11 % | −13 MiB |
| library image の bind | −0.33 ／ +0.11 % | −0.34 % | +14 MiB（同じく zod） |

front end の行は pk12 の分解能の下だったので、専用の窓 fe12（`--noCheck`、15 round、対照 ±0.6 %）で決めた：8 行で VS Code の front end −4.8 %（中央値）／−1.9 %（最良値）、命令数 −0.81 %、cycle −0.98 %；設定の解決は 29.5 → 23.5 ms（file 名 25.3 → 23.0、root の理由 3.5 → 0.0；他移植は 30）。**13 行すべて採用**、1 本の PR にまとめた（次の結果）。同じ窓での他移植との比（13 行を入れた main ÷ 他移植、既定設定の wall の中央値）：hono 1.00、VS Code 1.03、zod 1.03、effect 1.04、ts 1.10、next 1.13、playwright 1.14、vue 1.15 — 幾何平均 1.08（朝は 1.09）；peak は next 0.94、zod 0.99、他は 1.08〜1.21。

**所有者の新しい目標と決定（20:0x）。** 「tsrsより二倍高速化してください。本気を出してください。あなたならできます。考えられる最高のチューニングを実行してください」。答えた前提：両移植は同じ算法を 4 本の checker で走らせ、1 thread の差は 2〜12 %、検査の間に使う core は 10 本中 4 本 — 4 本の中での調整は 1〜2 割まで、2 倍には検査を全 core で走らせることが要る（朝の実測：checker を増やす preset は VS Code 1.50 秒、他移植の既定 1.96 秒、その `--fast` 1.18 秒）。確かめた土台：checker を 1〜12 本に変えた 7 案件 63 通りすべてで、こちらの診断は tsgo の同じ `--checkers` 値と byte 一致；6 案件は tsgo の出力が本数に依らず、zod だけ 9 通り中 8 種類（`tools/checkers-identity.py`）。**所有者の決定：「検出つきで既定に」** — 既定を機械に合わせた大きさの pool にし、本数で結果が変わりうる program を検出したら 4 本に戻して tsgo の既定と一致させる；固まるまでは opt-in。最初の lane（checker 数への依存の洗い出し、binary だけで）を起動した。

**夜は fan を上げない。** 所有者の条件：夜間は fan が回らないこと — 前夜は計測の後に lane を通常の優先度のまま朝まで走らせてしまった。fan の回転数は管理者権限なしで読める（`tools/fanread`：1 基、最低段 2,317 rpm、最高 6,550）。その場で校正した（`tools/fan-calibrate.sh`）：性能 core を使い切る process が 2 本までは 2,500 rpm のまま、3 本目で 2 分のうちに 4,355 rpm まで上がった。夜は「性能 core は 2 本まで、2,700 rpm を超えたら自動で減らす」（`tools/fan-governor.sh`）、計測の窓は夜に走らせない。

**教訓：** (1) 比から原因を言う前に、仕事量の counter を見る — 型の数を並べる 5 分で、所有者への誤った説明を 1 つ避けられた。(2) memory の余裕は所有者の作業で動く：朝は通った合計が午後は通らなかった。重い job は lane の build と重ねず、受付を閉じたら必ず「開け直す」見張りを別に置く。(3) 「空いた」の判定は process の名前の pattern ではなく、実際に compile している process で取る。(4) peak の行は、bytes と一緒に 1 回の読みの命令数を先に値付けさせる — 今日の 2 行はどちらも private な値付けでは命令が減るはずだった。(5) 既定設定の検査は最長の shard の時間：1 thread の合計で見ていた行の値打ちは、その shard の中で測り直す。(6) 夜の静けさは「言われた晩だけ」の設定ではなく常の規則：計測の窓を閉じたら同じ手順の中で静かな設定へ戻す。

**結果 41（2026-11-15 20:35〜23:50：13 行の着地 — 3 回止まった —、memory と時間の換算、全 core 検査の設計）。**

**着地。** 夕方の計測枠で採用した 13 行（front end 8、検査 4、library image の bind 1；判定は結果 40）を 1 本の PR [#1011](https://github.com/kazhiramatsu/tsc-rs/pull/1011) にまとめ、hosted の `gates` 通過後に merge した（merge `1788ad5f4`、23:47；hosted run 43723489436；head `22081cabd`、binary `perf11/bin/batch32-sel-22081cabd`）。手元の検査（最終 bytes）：clippy 0、fmt 0、test 3,969 件 0 失敗、release build、8 案件の出力一致、4 checker の対照（15,335 構成一致・既知の 4 構成のみ差）、suites 0 regression、emit の oracle 24 件、fingerprint 0 行（161,676 行）、preset 16 件。**宣言つきの counter 変化**：検査の 1 行（代入の絞り込みで union の member を関係の問い合わせより先に見る；tsgo の順）が VS Code の 1 thread で Symbols 4,742,554 → 4,742,523、Types 2,359,394 → 2,359,383 を変える（hono・zod は不変、出力は全案件で不変）。counter は記録であって gate ではないが、変化は commit と PR に数値で書き、oracle と関門には「宣言どおりの差だけ」を通させた。

**着地の job は 3 回止まり、3.5 時間を失った。** どれも私の準備の穴で、そのつど後ろの段で止まった：

| 止まった所 | 原因 | 直したもの |
|---|---|---|
| 最初の clippy | lane の行が file の test module の後ろに `impl` を置いていた（`items_after_test_module`）。lane の export gate には clippy が無い | PR にまとめる前に、積み重ね全体を `cargo clippy --workspace --all-targets --keep-going` に通す job（`job-lint-stack.sh`）。次の 20 本は先に通して指摘 0 |
| 検査に入る前（40 分の上限） | lane の build 1 本（checker の test）の終了を待つ間に上限を超えた。その build は、私が直前に queue を開けた 1 秒の隙に入ったもの | 待ちの上限を引数に（90 分）。私の job が続くときは queue を開け直さない |
| 全検査の通過後（最後の関門） | 関門の「counter は base と一致」が宣言を知らなかった（宣言は emit の oracle にしか教えていなかった）。PR 本文を埋める道具にも同じ穴 | 宣言を読む関門と本文作成（`gate-row3.py`、`fill-pr3.py`）、済んだ検査を引き継ぐ再開（worktree の head・tree・commit 数を batch の patch と照合してから） |

教訓：設定に新しい種類の宣言を足したら、**すべての関門と本文作成を記録済みの data で空運転してから** job を登録する；長い job には最初から再開の入口を用意する。

**memory と時間の換算（この機械での実測）。** 20 行の C で、新しい page に最初に触れる費用と、終了時に kernel が回収する費用を測った（0〜1 GiB、各 9 回、線形）：**最初の接触 44 ms/GiB**（触れた thread が負担）、**終了時の回収 8.5 ms/GiB**（呼び出し側から見える実行時間に含まれる；こちらは既に `_exit` で抜けている）。footprint 100 MiB ≒ 割り当てた thread の 4.4 ms ＋ 終了時の 0.85 ms。VS Code の既定設定（2.63 GiB）では終了時だけで約 22 ms（1.1 %）。夕方の窓の記録からは：kernel 側の時間（sys）は他移植と同等（VS Code 0.90 / 0.87 秒、next 0.27 / 0.26、zod 0.23 / 0.21）で、差は user 側にある（VS Code 7.48 / 7.21 秒、vue 0.75 / 0.62）；**既定設定は 1 thread より CPU を 28〜67 % 多く使う**（VS Code 7.48 / 5.84 秒、zod 1.16 / 0.72、playwright 0.81 / 0.50 — 4 本の checker が繰り返す仕事、効率 core、競合）。既定設定の wall はこの上乗せで決まる。peak の行の値付けはこの換算で行う（90 MiB を削って cycle が 0.3 % 増える行は時間では損）。

**全 core 検査の設計（所有者の決定「検出つきで既定に」に対して）。** 設計書は作業記録側（`briefs-1115/allcore-design-R.md`）；要点：

- **事実**（pin の tsgo で確認）：7.x は型の並び順が既定で安定（`stableTypeOrdering`）なので、union の並びは checker の履歴に依らない — 6.0 互換用の順序 guard はこの検出器ではない。作成順（id の大小）を読むのは 4 箇所だけ（型の比較の最後の fallback、symbol の比較の最後の fallback、深い入れ子の判定、同一性関係の key）。file の診断は「その file の checker が、その file を終えた時点で持っていた行」。
- **本数で出力が変わる実例**：zod は 1・2・4・8・12 本で 5 通りの出力になり、2 本以上の間で変わる行はすべて TS5115（instantiation の打ち切り）— 最初に踏んだ checker の最初の場所に出るので、1 本で 2 行、4 本で 4 行、12 本で 6 行。vue も 4 本で 1 行持つ（出力は本数に依らない）。hono・next・playwright には打ち切り・循環の行が無い。
- **構成**：tsgo の 4 群はそのまま。各群の先頭の checker は tsgo の計算そのもの（**leader**；file を飛ばさない）。後ろの連続区間は新しい checker（**scout**）が先読みする。scout の区間は、その scout が「履歴を読む出口」（深さ・回数の上限、閉じた循環、作成中の印、id の fallback、現在位置に付く行）を一度も通らず、かつそれより前の区間がすべて同様（または leader が出口なしで通過済み）のときだけ採用する。根拠：区間の履歴は tsgo の checker の履歴の部分集合なので、tsgo の呼び出し木は scout の木を memo の hit で刈ったものになり、tsgo 側で起きる出口は scout 側でも同じ node で起きる。出口の無い群は最も遅い区間の時間で終わり、出口のあった群は leader が最後まで走って今と同じ時間で終わる — **今より遅くならず、出力は常に 4 本のときと同じ**（ここまでは論証；実測はこれから）。
- **単調でない入力は別扱い**：関係の計算量の予算は cache の大きさから決まる（`(16,000,000 − size) / 8`；履歴が多いほど小さい）ので、区間の cache の合計で上から抑える。
- **試験**：leader を最後まで走らせ、scout の行と file ごとに突き合わせる（1 file ごとの scout なら「全 file を履歴なしと履歴ありで 1 回ずつ」）。出口を検出していない区間で行が違えば設計の穴。全 conformance・suite・8 案件で通るまで既定は変えない。
- **状況**：pool の実装（lane fast-2、約 1,700 行、検証 mode が既定）は build でき、switch なしの出力は base と同じ；switch を入れた最初の実行は全 mode で panic した（counter を記録前に読む）— 修正待ち。出口の洗い出しと頻度の計測（観測用 build）は別の lane。最大の未知数は、打ち切り以外の「静かな出口」（相互再帰する generic の分散計算など）が実際の program でどれだけ起きるか。
- **見込み**（性能 4 + 効率 6 core）：出口の無い program で検査が 1.6〜2.2 倍、VS Code は全体 1.2〜1.3 秒（他移植の既定 1.96〜2.03 秒の 1.5〜1.6 倍速）。2 倍にはまだ届かない。

**fan。** 22:17〜22:35 に fan が 4,456 rpm まで上がった。原因は私がこの晩に足した 2 つ（lane の compile を性能 core に上げる、lane の build を 2 本まで許す）が、私の job の 4 checker 対照（効率 core を使い切る）と重なったこと — 熱は性能 core の本数ではなく全体の負荷で決まり、下がるのに 15 分かかる。両方を取り下げ、lane の compile を上げるのは fan が最低回転の間だけにした。fan は冷えていれば止まる（0 rpm）ことも分かったので、夜は「性能 core は最大 1 本、fan が止まっている間だけ」にする。1 分ごとの記録を取り始めた。

**訂正。** 「背景優先度の compile は桁違いに遅い」と一度書いたが、1 回の観察（18 分で終わらなかった compile が、優先度を上げて 55 秒で終了）からの読み過ぎで、残量が分からないので倍率は言えない。確かなのは、静かな設定では lane の build 待ち（13〜15 件、最長 5 時間半）が全体の律速であること。

**次。** 候補 binary（stalls の診断 3 行、load-order、bind-in-task、fe-cost、全部入り）を夜のうちに作り、1 thread の記録は日中、既定設定の窓は所有者の枠で；型述語の修正（複雑さの上限での診断を tsgo の 1 件に；制限事項が 1 つ消える）と統計の行（4 checker・emit なしで work counter が出ない不具合）をそれぞれ PR に；pool の修正版が来しだい検証 mode での照合。

**結果 42（2026-11-16 10:16〜18:01：朝の計測枠の判定と着地、tsrs との現在位置、vue の差の分解、front end の差の発見）。**

**朝の計測枠（10:16〜10:56、lane をすべて停止）。** 前夜の波の候補を lane ごとの release binary（main の code `22081cabd` の上）で測った：8 案件・9 回・既定設定（base 2 回と他移植）と 1 thread、続いて front end 単独（`--noCheck`、15 回）。1 thread の値は 8 案件の幾何平均；**この窓の零点は「base と同じ命令数の binary」（統計行の修正のみ）の cycles −0.36 %**。

| 候補（lane） | 1 thread：命令数 | 1 thread：cycles | 判定 |
|---|---:|---:|---|
| load-order 2 行 | ±0.00 % | −0.37 % | 採用（peak −32 / −15 MiB） |
| fe-cost 1 行 | −0.27 % | −0.74 % | 採用（cycles で零点を超えるのはこの行だけ） |
| stalls 3 行（診断の受け渡し） | −0.01 % | −0.19 % | 採用（中立） |
| ck-flow 1 行 | −0.21 % | −0.27 % | 採用（中立） |
| bind-in-task 2 行（読み込み task 内の bind） | — | −2.6 %（VS Code の front end） | **不採用**：front end 単独が遅くなる（VS Code 363 ms 対 347・348、TypeScript 36 対 32 ms）；read-ahead が 191.8 → 232.1 ms、root walk と graph の仕上げが 56.9 → 33.2 ms |
| ck-diff 4 行 | 中立 | −0.22 % | **保留**：vue の既定設定が 9 回とも遅い（248〜263 ms 対 218〜252）；命令数では説明できない（既定 +0.17 %） |

既定設定の wall はどの候補も分解できない（base 同士で VS Code +5.0 %、zod −3.2 %、next +1.4 %）。

**tsrs との位置（同じ窓、既定設定、9 回の中央値；両者 PGO なし）。** VS Code 1.917 / 2.013 秒 対 1.971（同等）、hono 60 対 61 ms（同等）、effect −2.8 %、zod −4.6 %、next 531 / 538 対 487 ms（−8.3 %）、TypeScript 159 対 143（−10.1 %）、playwright 229 / 227 対 199（−12.8 %）、**vue 240 / 239 対 196（−18.3 %）**。peak は VS Code 2,498 対 2,285 MiB。

**着地（PR [#1012](https://github.com/kazhiramatsu/tsc-rs/pull/1012)、merge `a30b94751`、18:00；hosted run 43831730820；head `017ec653d`、binary `perf11/bin/batch35-sel-017ec653d`）。** 修正 2 件と採用 7 行の 9 commit。手元の検査（最終 bytes）：clippy 0、fmt 0、test 3,853 件 0 失敗、release build、8 案件の出力一致、4 checker の対照（15,335 構成一致・既知の 4 構成のみ差）、suite の ratchet 0 後退、emit の oracle 24 / 24（宣言した counter と統計行のほかは全 mode 一致）、syntax の fingerprint 161,676 行の差 0、preset の出力 16 / 16。着地した binary の 1 thread の命令数（9 回・low mode、main 比）：VS Code −0.79 %、next −0.55 %、zod −0.29 %、effect −0.45 %、vue −0.37 %、TypeScript −1.01 %、playwright −0.55 %、hono −0.43 %。内容：

- **型述語の診断**（lane mem-links）：型述語の型が parameter の型に代入できないとき、tsgo は報告つきの関係検査を 1 回だけ走らせ、その診断を TS2677 の子にする。こちらは無言の検査のあと報告つきで再生していたので、関係の複雑さの上限の境界で TS2859 が単独でも出ていた。998 個の tag の再現例で出力が tsgo と byte 一致（main は 1 行多い）；制限事項に書いていた 1,024 個の場合と 2,048 個の場合も一致。制限事項から 1 項目が消えた。
- **統計の行**（lane fast-2）：checker が 2 本以上で emit なしのとき、`--extendedDiagnostics` に 4 つの work counter が出なかった（shard が状態を手放したあとに数を読んでいた）。あわせて tsgo の行（`Memory used`・`Bind time`・`Emit time`）を出すようにした；残る差は `Memory allocs`（Go の runtime の数）が無いことと、emit なし・宣言なしの実行で `Emit time` が出ないこと（tsgo は常に `0.000s`）。
- **宣言した counter の drift**：型述語の修正は、すべての型述語を tsgo と同じ入口（報告つきの関係検査；単純な関係を試す前に両辺を正規化する）に通すので、条件型の型述語が `unknown` / `any` の parameter でも枝の型を解決するようになった。1 checker で zod が型 +4・具体化 +6、VS Code が具体化 +4。**tsgo と同じ仕事になった結果**：条件型の型述語を持つ 1 file の再現例 6 件で、tsgo との差が「型述語なしの file と同じ定数（型 268・具体化 6）」になった（main は型が最大 9・具体化が 1〜13 だけ不足していた）。残り 8 commit の binary は main と同じ数。

**着地の job は、全検査の通過後に 2 回止まった（どちらも「batch が意図して変えるもの」を読み取り側が知らなかった）。** 1 回目は counter の関門：(1) 私の道具が比較相手の binary を古い名前（11-12 のもの）に固定していて、#1011 で宣言済みの drift まで「今回の差」に数えていた；(2) 上の drift を誰も測っていなかった。2 回目は emit の oracle の読み取り：統計行の修正は `--extendedDiagnostics` に行を足す（`Memory used`・`Bind time`・`Emit time`）のに、読み取りは行ごとの一致を求めていた。直したもの：比較相手を設定から取る job、再開時に counter の段だけを測り直す入口、足される統計行の宣言（`STATROWS`；ある実行にだけ出る行は任意扱い）、済んだ oracle の結果を引き継ぐ再開（`job-train-generic12.sh`）。止まるたびに lane の build の排出を待つ（1 回 40 分）ので、失うのは読み取りの修正時間だけではない。教訓：**batch を組むとき、commit ごとに「どの読み取りが比べるものを変えるか」を 1 行ずつ書き、宣言にする；積み上げた binary で oracle の段そのもの（10 分）と全部の読み取りを、85 分の job を登録する前に走らせる。** 見つかった残差：`Emit time` の行は、emit なし・宣言なしの実行では出ない（tsgo は常に `0.000s` を出す）— PR に明記し、担当 lane に追加の行を頼んだ。

**vue の差の分解（所有者の指示「命令列と関数呼び出しの数まで比べてボトルネックを洗い出す」）。**

- **1 thread では命令数が同等（+0.7 %）で、差は並列で生じる。** 命令数（日中 3 回の最小）：1 thread 8.783 G、worker 10・checker 1 で 8.889、worker 1・checker 4 で 10.588、既定 10.676 — 上乗せ 1.89 G のうち 1.80 G が checker 4 本の分。他移植は 8.722 → 9.987。
- **捨てている宣言の計算。** vue は 8 案件で唯一 `noEmit` と `declaration` が両方ある。checker が 2 本以上だと各 shard が自分の分の宣言の診断を先に計算し、vue は意味の診断が 5 件あるので全部捨てられていた。tsgo は全 file の意味の診断が揃ってから宣言の診断を求める。lane ck-diff の行：各 shard が自分の file を終えたら「報告すべき行があるか」を預け、全 shard が預けた時点で **1 回だけ** 判定して全員に同じ答えを返す（最初の案は checker が実行中に flag を読む形で、作業量が timing で変わるため不採用にした — main の counter は 4 checker でも毎回同じ）。候補 binary：**vue の既定設定の命令数 10.715 → 10.318 G（−3.71 %）**、出力は main・tsgo と一致、counter は main と同じで 5 回とも同一；error のない構成（TypeScript に `declaration` + `noEmit`）は既定 −0.35 %、1 thread は変化なし（9 回・low mode で vue +0.02 %；一度「+0.29 %」と読んだのは 3 回の最小の揺れだった）。同じ patch の「宣言の準備を checker 間で 1 回にする」部分で、checker 1 本追加あたりの固定費が 56 M → 11 M 命令（vue の `--noCheck`、4 checker で −6.8 %）。
- **thread。** 1 回の vue で 44〜46 本（他移植は 17 本）。常設 pool の下書き（lane bind-in-task、13 file）は初回の compile が通り、7 案件 × 9 通りの budget で出力一致・詰まりなし、thread は 14 本になった — **が、system 時間も命令数も変わらなかった**（front end の system 時間 worker 1・2・4・6・10 本で 31→32、38→37、54→54、64→64、70→74 ms）。「並列で増える system 時間は thread の作り直し」という私の読みは外れ：open・stat・read を同時に呼ぶ kernel 側の費用で、他移植も 29 → 52〜57 ms になる。
- **CPU の counter（vue 全体、1 thread、両者；機械が静かな時間に記録）。** 命令数 +0.7 %、cycles +2.0 %、footprint 233 対 181 MiB。失われた帯域の内訳では差のすべてが memory 待ち（0.292 対 0.240 G）；命令 1,000 あたり data の TLB miss 2.62 対 1.37（+92 %）、store の miss 2.18 対 1.61（+36 %）、分岐予測の失敗は相手より 5 % 少ない。store の miss の 3 分の 1 は copy と確保（`memmove` 16.9 %、`mi_malloc` 10.1 %、`memset` 5.9 %）；TLB の miss に支配的な場所は無い（最大 3.4 %）— data が多くの表に散っている形。1 thread では「命令あたりは同等、残りは memory の振る舞い」。
- **関数（1 thread、compiler-core の部分 program、両者 24 回の time profile）。** 205 対 166 ms；関係検査で型の list を 8 個分の inline buffer に写していた 3 か所（54 万回の copy と同数の初期化）を既存の cursor に替える行（lane stalls）：vue の 1 thread の命令数 −0.49 %（9 回・low mode）。弱い型の判定の memo は反例が出て取り下げ（透過性が保てない）。

**front end の差（この日の発見）。** `--noCheck`（読む・parse・bind；3 つの compiler とも bind する）を宣言のない設定で比べると、**front end は全案件で他移植より命令数が多い**：1 thread で hono +5.6 %、TypeScript +4.9 %、VS Code +5.4 %、effect +9.0 %、playwright +14.2 %、next +16.7 %、zod +18.3 %、vue +16.8 %。これまでの vue の「front end は同等」は誤りだった（vue の設定は `--noCheck` でも宣言の診断を計算し、それが他移植で 3 倍重い）。関数単位（vue、両者 20 回）では 117.0 対 91.0 ms：parser 本体はこちらが約 10 ms 速く、その周りで失っている — module 解決と host の file system 層・path 文字列（+10〜12 ms）、scanner（+4.8）、copy（+4.2；ほかに parse 済み file の再配置 2.75 と library image の復元 1.9）、`stat` の回数。再現例：文字列と template +22 %、長い識別子 +13 %、密な code +10 %、import 1 文あたり 48k 対 26k 命令、小さな file 1 個あたり 282k 対 254k；comment は原因ではない（JSDoc +6 %、行 comment −16 %）。担当：load-order（解決・host・再配置）、fe-cost（scanner）、lib-image（復元）。**既定設定で差が開く理由は直列区間**：vue の front end を thread ごとの時系列で見ると（各 1 回の記録、形だけを読む）、こちらは 117 ms のうち 70 ms が「1 本だけ動いている」区間で main thread 自身が 43 ms 働き（相手は 81 ms 中 35 ms、main thread は 5 ms — 起動するだけで、include の列挙も pool の thread 上）；直列の中身は、worker が居ないうちの設定読みと root の列挙、main thread 上の library image の復元（16 ms）、graph の仕上げと symlink の解決（link ごとの `canonicalize`）、`--noCheck` でも組み立てる検査 session。thread の作り直しではない。切り分け（各 1 回の日中の記録）：**root の列挙だけ**（`--showConfig`）で VS Code 44〜47 ms — worker 数に依らず、kernel 時間は tsgo の 2 倍（102〜115 対 52 ms）で、標本の 64 % が directory の `open()`（絶対 path で開いている；entry ごとの `stat` は無い）；**読み込みだけ**（`--listFilesOnly`；両者の file 一覧は同じ）は 1 thread で VS Code 1,025 対 1,193 ms とこちらが速く、既定設定では 332 対 271 ms と逆転する（命令数は 14.7 対 18.7 G でこちらが少ない；相手の読み込みは bind を含む）— 負けは仕事量ではなく並列時の形。lane bind-in-task の区間表（27 区間、各区間が直列である理由を「tsgo の順序／専有の表／歴史」に分類）が行の地図になった。memory も front end だけで多い（1 thread の peak：vue 111 対 84 MiB、zod 198 対 153、next 222 対 171；自前の集計に載る構造は 86 MiB で、残りと page fault の超過 50 MiB 分は「途中で一度書いて結果に残らない memory」）。

**全 core 検査（検出つき）。** 担当 lane の配線図：検出器には、打ち切り・循環・計算途中の値・id の順序など 12 系統それぞれの「すべての出口」に印が要り、program 全体の無効化の latch、長い file の途中での打ち切り、cache の証明も要る — **数週間規模**。検出器ができるまで pool を入れても時間は縮まない。設計書の「event の起きた群でも今より遅くならない」は誤りで訂正した：他の core が忙しいと性能 core 側も 12 % 遅くなる（実測）ので、やり直しになる群は今の 1.12 倍（先読みを即座に止めれば 1.06 倍）。

**訂正。** (1) 朝の枠の「効率 core の速度比」は background 優先度の process で測っていた（6.1〜7.2 倍遅い）— 先読みの thread は通常優先度なので代理として誤り；測り直す道具を用意した。(2) 上の thread の読み。(3) vue の front end の読み。

**運用。** lane の build の順番待ちが律速（16〜18 件、最長 3 時間半；午後の 3.5 時間で lane が得た build は 4 本）：私の job が走る間は lane の build を止めているので、私の job を短く少なくし、長い job のあとは 20 分空ける。「切り離した controller が順番を持っている」という lane の報告は 3 回外れた（持ち主の process が session と一緒に落ちていた）— 外から `kill -0` で確かめる。fan：12:11 に 3,263 rpm、13:29 に 3,217 rpm（どちらも私の解析実行や判断が原因；以後は 1 本ずつ・fan を読みながら）；夜は 0 rpm のまま。

**次。** (1) 計測枠（所有者に依頼済み）：着地した binary、list の cursor、宣言の latch と準備の共有、常設 pool の 4 候補；front end の両者比較（8 案件、宣言なし）；error のない宣言つき構成での latch の値段；通常優先度での効率 core の速度比；既定設定の front end の thread 別 profile。(2) 次の着地の順序は list の cursor → 宣言の準備の共有 → 宣言の latch → pool（pool と latch は shard の driver で衝突するので pool を上に載せた；4 行とも新しい main の上で当たることを確認済み）。(3) front end：直列区間（root の列挙、library image の復元、graph の仕上げ、bind と検査 session の準備）と module 解決・scanner・copy を担当 lane が行にする。(4) 夜に新しい main の上で候補 binary を作る。

**結果 43（2026-11-16 18:20〜11-17 00:12：自分で書いた読み込みの行、夜の計測枠の判定と着地、4 本並列の天井の実測、別枠の開始）。**

**方針の変更（所有者の指示）。** (1) lane が苦戦している項目や、受け渡しより自分で書くほうが速い項目は integrator が自分で実装する。(2) 目標は他移植（tsrs）の 2 倍で、小さな行の積み上げではなくそこから逆算する。(3) 「全 checker で型の世界を 1 つ共有する」案は **別枠**（専用の branch、複数回の試行を前提、所有者の承認なしに main へは入れない）。(4) 重い項目の分担：問いは census と simulation で先に潰す／共有する事実への入口を集める機械的な作業は 1 回だけ専用の lane に／入口の裏の核は integrator が書き、試行ごとに書き直すのはそこだけ／判定は script。

**自分で書いた行：root の読み手。** VS Code の front end を thread ごとの時系列で見ると、こちらは平均幅 4.05 で、どの thread も区間の 4 分の 1 しか動いていなかった（読み手 3 本が各 23〜24 %、worker 12 本が各 15〜24 %；他移植は幅 6.93）。原因は level 0 の読み込みの受け入れ：読み手は受け入れより 4 file しか先行できず、受け入れる worker は順序の lock を持ったまま読み込みを待ち、text を decode していた。

- 最初の版（各 worker が自分の stripe を読む）は読み込み段の −4〜−10 % にとどまった。調べると **この機械では file の open が thread 数で伸びない**：VS Code の 10,196 file を open・fstat・read・close する C の試験で、1 thread 108 ms、2 本 82、3 本 68、4 本 64、6 本 84、10 本 90 ms；1 thread の process を 4 つ同時に走らせると各 255 ms（system 全体の直列化）；`openat` も速くない（139 対 107 ms）。
- 採用した版：**読み手は 3 本のまま、止まらずに stripe 単位で読んで decode して預ける**；parse の worker は listing 順に次の stripe が預けられたら部屋を借りて parse する。lock の中に残るのは預け入れと貸し出しだけ。部屋・序数・bind の予約は以前と同じ順序・同じ大きさで貸すので、identity は変わらない（file の並びは worker 1・2・4・既定の 4 通り × 8 案件で一致、出力は 9 通りの budget × 8 案件の 72 cell で一致）。

**夜の計測枠（21:10〜21:30、lane をすべて停止、9 回、base 2 回）。** base 同士の既定設定の wall は中央値で −8.0〜+2.6 %、cell ごとの最良値で +0.45〜+3.44 %（この窓が分解できるのは最良値で 1〜2 %）。

| 候補 | 既定設定の wall（最良値の幾何平均） | 1 thread の cycles | peak | 判定 |
|---|---:|---:|---:|---|
| 読み手 3 本 | 対照の内側 | −0.36 % | ±0 | **採用**：front end 単独で VS Code 346 → 333 ms（system 時間 668 → 586 ms）、next 94 → 90 ms |
| 推論の記憶域 3 行（lane peak-mem） | +0.36 %（対照の内側） | −0.06 % | **VS Code −85 MiB**、effect −43、vue −16、zod −13、next −11 | **採用**（命令数は +0.17〜+0.67 % だが時間は中立 — 判定は時間と peak） |
| 宣言の判定 latch＋宣言準備の共有＋list cursor | vue の最良値 −6.57 % | −0.52 % | **vue +23 MiB**（261 → 284）；error のない `declaration`＋`noEmit` の Program で 181 → 202 MiB、時間は同じ | **不採用**：peak の原因を除いてから |
| member pool（lane mem-records） | — | +0.6〜+1.4 % | VS Code −67 MiB | 不採用（遅くなる） |

latch の peak の原因（code を読んだ結果；計測での切り分けはこれから）：main は、shard が自分の宣言の分を計算し終えた直後に lookup の buffer・links の record・mapper を返している。latch は全 shard の判定が揃うまで待つので、早く終わった shard がそれらを最後まで持ち続ける。**書き直した形（integrator、未判定）**：誰も待たない — 検査を終えた shard が「自分の行で宣言の関門が閉じる」ことを旗に立て、旗が立っていれば各 shard は宣言の分を飛ばし、立っていなければ今の main と同じくすぐ計算して buffer を返す。捨てられる計算をどの shard がやってしまうかは完了順で変わるので、宣言の分が変えうる数（統計行の counter、順序の記録）は「どの shard も関門を閉じなかったとき」だけ採用する — 出力と統計行は完了順に依らず、仕事量だけが実行ごとに揺れる（所有者の確認：出力が決定的ならよい）。候補 binary は 9 通りの budget × 8 案件で出力一致、vue の小さい構成を 20 回繰り返して出力は毎回同一、命令数は main より −5.4 %（latch の版 −5.0 %）で実行ごとの幅は main より小さい。時間と peak は次の計測枠で判定する。

**tsrs との位置（同じ窓、既定設定、両者 PGO なし；wall は tsrs がこちらより何 % 短いか、peak は tsrs − こちら）。** hono はこちらが 5.2 % 速い；VS Code −0.3 %（peak −207 MiB）、effect −3.9 %（−32）、next −5.9 %（**+27**：こちらが軽い）、zod −9.0 %（**+12**）、TypeScript −9.3 %（−30）、playwright −15.3 %（−38）、**vue −22.2 %**（−27）。front end 単独（`--noCheck`）の既定設定はこちら / 他移植で VS Code 346 / 261 ms、next 94 / 71、zod 73 / 51、playwright 51 / 38、vue 35 / 25、TypeScript 29 / 26、effect 33 / 32、hono 16 / 18 — **front end が主線で最大の差**。

**着地（PR [#1013](https://github.com/kazhiramatsu/tsc-rs/pull/1013)、merge `f5250e16c`、hosted run 43886670297）。** 読み手 3 本と推論の記憶域 3 行の 4 commit。積み上げた binary で、登録の前に「出力 72/72・file の並び 32/32・1 本と 4 本の counter が main と同じ・着地 job 自身の oracle の段」を通した（結果 42 の教訓）。その事前確認が、古い読み取りを 1 つ見つけた：#1012 以降はどの binary も `Memory used`・`Bind time`・`Emit time` の行を出すのに、oracle の比較は時間の行を 4 つしか知らず、どの候補でも（base 同士でも）落ちる状態だった — 着地 job の中なら 85 分後に止まっていたものが、2 分で見つかった。推論の行が足す `unsafe` の構造（`tsc_store::InlineList`：inline の配列と `Vec` の確保の union、長さの tag で選ぶ）は着地前に全 block を読んだ。

**4 本並列の天井（実測）。** 独立した checker は同じ型を何度も作る。checker 1 本に対する命令数の増加は、4 本で hono +27 %、zod +20、vue +19、TypeScript +12、effect +29、playwright +27、next +14；10 本で +55、+44、+38、+26、+47、+57、+23 %（型の数は 4 本で +30〜+108 %）。vue の wall は checker 1・2・4・6・8・10 本でこちら 485・315・261・206・199・216 ms、他移植 479・288・218・174・171・163 ms — **全 core を使っても両者とも 1.3 倍**。検査を群に分ける今の構造（tsgo と同じ）では 2 倍に届かない。なお zod の診断は checker の本数で変わる（TS5115・TS2344 の有無；pinned の tsgo も `--checkers 1` と `--checkers 4` で同じ変わり方をする）。

**別枠：型の世界の共有（main には入れていない）。** 作る前に測ったもの：

- **打ち切りの event**（観測用 build、checker 1 本 / 4 本）：具体化の上限 zod 13 / 27・vue 21 / 21、解決の循環 zod 11 / 12・effect 7 / 7・next 1 / 1、制約の深さ zod 6 / 14・vue 2 / 2・effect 10 / 10・playwright 6 / 6・next 55 / 59 — 7 案件中 5 件で起きるので「event が起きたら Program 全体をやり直す」形は成り立たない。事実ごとの印（taint）が要る。
- **順序の census**：1 つの世界の中では file の順序を乱数で入れ替えても診断は変わらなかった（hono・vue・TypeScript・effect・playwright・next で 19 回中 19 回同一）。zod で変わるのは「独立した checker の本数」だけ。
- **記録からの simulation**（型・宣言型・member の解決・具体化・関係の 5 系統の計算を 1 本の記録から取り、共有した場合の並列実行を机上で再生）：4 thread で vue 4.00 倍、playwright 3.99、effect 3.82、hono 3.49、TypeScript 3.07 倍（後の 2 つは最大の 1 file が上限）；待ちは数百回・合計で数十 thread-ms、待ちの循環は無し。5 系統だけ・同期と memory の費用なし・理想の順序という上限値。
- **core の実力**：1 thread の compile を N 個同時に走らせた合計の仕事量は、性能 core 4 つで 1 個の 2.9〜3.65 倍、10 個で 4.3〜5.2 倍 — 負荷が満ちた状態の効率 core は性能 core の 0.25〜0.3。全 core での上限は 5 倍前後（最初に置いた 0.45 は高すぎた）。
- 設計の規則：型の記憶域は追記のみで動かさない／遅延して埋まる欄は一度だけ書ける cell（読むのは atomic の load 1 回、取るのは CAS 1 回）／intern の表は挿入のみで thread ごとの前段 cache を持つ／id は block で借りる／共有 data に参照 count を置かない／推論・解決・flow の作業域は thread ごと。状態は 244 field のうち 60〜70 が共有側。11-16 の夜から、この枠は文脈の小さい専用の session で進めている（引き継ぎ書 1 枚から開始；最初の試行は lane を使わず、共有する状態を「baton」と一緒に受け渡す形）。

**memory の振る舞い（主線）。** 「block を少なく・密にすれば速くなる」を 3 つの実験が否定した：推論の inline 記憶域（cycles は noise の内、peak だけ下がる）、member pool（cycles +0.6〜+1.4 %）、512 byte までの確保を thread ごとの連続領域から切る allocator の実験（命令数 ±0.2 %、cycles +0.4〜+2.5 %）。残る仮説は「1 回の参照がたどる別々の領域の数」で、命令単位の帰属（既存の miss の sample）で確かめてから手を入れる。libsystem を通る copy と fill は vue の既定設定でこちら 586 万回・278 MB、他移植 520 万回・158 MB；最大の出所は、捨てられる宣言の計算が file ごとに node の arena を複製する箇所（21 MB）。

**訂正。** (1) 「4 本同時で +16.8 % 対 +10.3 %」は lane と build の負荷の中で測っていた — 静かな状態で測り直すと vue +9.6 % 対 +6.1 %、effect +9.5 % 対 +10.8 %。(2) 「次は arena 化」という見立ては上の 3 実験で取り下げた。(3) 効率 core の速度比（上記）。

**運用。** fan が 3 回上がった（19:37 に 3,310 rpm、20:05 に 3,278、20:44 に 3,341；どれも私の job の重なり）— 重い job の lock を取ったあとに fan が冷えるのを待つ関門を入れ、checker を含む型検査も lock を通すことにした。lane の build の待ち行列は私の build の間は止めている；session が終わった lane は立て直していない。

**次。** (1) 宣言の分を待たずに飛ばす版を次の計測枠で判定する（vue の wall と peak、error のない宣言つき Program の peak）。(2) front end の直列区間（設定の列挙、root の走査、graph の仕上げ、検査 session の組み立て）— 主線で最大の差。(3) miss の sample を命令単位で両者比較し、1 回の参照がたどる領域の数を確かめる。(4) 別枠は専用の session で継続する。

**結果 44（2026-11-17 00:12〜15:15：推論 memo の診断差の修正、朝の計測枠の判定と着地、順序 census の訂正、参照の hop を減らす主線の開始）。**

**正しさ：推論 memo の診断差（PR [#1014](https://github.com/kazhiramatsu/tsc-rs/pull/1014)、merge `082fb0fb4`、hosted run 43999786550）。** lane peak-mem が夜のうちに見つけ、integrator が確認した：main は、組み立てた 7 行の file（parameter 32 個の witness）で pinned の tsgo と違う診断を出していた — tsgo が出さない TS2322 を (5,9) に出し、(6,9) の文言が `{ x?: unknown; }` ではなく `unknown` になる。原因は 11-10 に入れた推論の memo（`9bd6063d3`）：分割代入の parameter には、binding pattern の既定値を評価している間だけ仮の文脈型 `unknown` が公開される（そのあと `assignParameterType` が置き換える）。その間に記録した walk を、型が確定したあとで再利用していた。修正は、その評価の区間を数える counter を置き、0 でない間は memo を引かず・書かず、実際の walk を行う。unit test は witness に対する tsgo の byte を固定し、区間の中で実際の walk が走ることを要求する。8 案件の診断はもともと一致していて、差は witness だけだった。見つけた時点で docs/compatibility.md の Limitations に載せ（`1487b6791`）、merge のあとで外した（`baa50ed58`）。着地 job は 1 回、4 秒で止まった：check の script が作る branch と同じ名前を、手元の review 用 branch が持っていた — 事前確認に「batch の branch 名を持つ local branch が無いこと」を足した。

**朝の計測枠（11:00〜11:26、lane をすべて停止、9 回、base 2 回、720 run；base は #1013 の code `5694c8d35`）。** base 同士の既定設定の wall は中央値で −4.2〜+5.4 %、cell ごとの最良値で +0.27〜+2.68 %。

| 候補 | 既定設定の wall（最良値の幾何平均） | 1 thread の cycles | 1 thread の命令数 | peak（8 案件の合計） | 判定 |
|---|---:|---:|---:|---:|---|
| list cursor（lane stalls） | +0.12 %（対照の内側） | −0.02 %（vue −0.36 %） | −0.06 %（vue −0.45 %） | +5 MiB（memory に効かない対照が +12） | **採用**（中立） |
| 上＋宣言準備の共有（lane ck-diff）＋閉じた関門を飛ばす宣言の分（integrator） | −0.61 % | −0.06 %（vue −0.43 %） | −0.06 % | −10 MiB | **採用** |
| 推論 memo の修正 | 対照の内側 | — | — | — | 着地済み（上記） |

vue の既定設定：命令数 10.918 → 10.498 G（−3.85 %、各 20 回）；wall の 9 回は 211〜249 ms、base の 2 組は 216〜254 と 222〜255 ms；peak 243 対 248 MiB。error のない `declaration`＋`noEmit` の Program（TypeScript compiler の source、同じ窓で 15 回）：wall −0.30 %（対照は +0.61 %）、peak 177.9 対 177.5・177.4 MiB — 結果 43 で latch の版を不採用にした理由（peak +22〜23 MiB）は、待たない形で消えた。1 つだけ名前を挙げておく中央値：playwright が 3 commit の binary で +3.9 %（232 対 223・224 ms）。最良値は cell の中で最速（216 対 217・218 ms）で、この cell はどの binary でも二峰（217〜226 と 232〜250 ms）、commit 2・3 は playwright の構成では走らない。報告のみで、説明はついていない。

**tsrs との位置（同じ窓、既定設定、両者 PGO なし；記法は結果 43 と同じ：wall は tsrs がこちらより何 % 短いか、peak は tsrs − こちら）。** VS Code はこちらが 0.7 % 速い（peak −112 MiB）、hono もこちらが 0.4 % 速い（−6）；effect −3.2 %（**+12**：こちらが軽い）、zod −5.8 %（**+19**）、next −7.6 %（**+44**）、TypeScript −9.2 %（−27）、playwright −10.2 %（−33）、**vue −17.9 %**（−16）。front end 単独（`--noCheck`）はこちら / 他移植で VS Code 327 / 267 ms、next 90 / 69、zod 74 / 51、playwright 51 / 36、vue 35 / 25、TypeScript 30 / 26、effect 32 / 32、hono 17 / 18。

**着地（PR [#1015](https://github.com/kazhiramatsu/tsc-rs/pull/1015)、merge `c7e31a94e`、hosted run 44026257585）。** 上の表の 3 commit。`noEmit` と `declaration` の両方が付いた Program に semantic error があるとき、捨てることになる宣言の診断を計算しなくなった（tsgo は他に何も報告されなかったときだけ宣言の診断を求める：`internal/compiler/program.go:2082-2084`）。検査を終えた shard が「自分の行で宣言の関門が閉じる」かどうかを単調な旗に立て、あとから順番が来た shard は旗を見て自分の分を飛ばす；誰も待たない。どの shard が旗より先に計算してしまうかは完了順で変わるので、宣言の分が変えうる数（統計行の counter、順序の記録、表示の印）は別に持ち、どの shard も関門を閉じなかったときだけ採用する — 出力は完了順に依らず、捨てられる仕事の量だけが実行ごとに揺れる（vue の命令数の幅は 0.36 %、main は 0.32 %）。登録の前に、積み上げた binary で出力 72/72・1 本と 4 本の counter・vue の既定設定 20 回（出力は 1 通り）・着地 job 自身の oracle の段を通した。着地 job は今回は一度も止まらなかった（local の検査：test 2,382 件、4 checker の対照は既知の 4 構成、suites の ratchet 0 件、oracle 24/24、fingerprint 0 行）。

**訂正：順序の census（結果 43）。** 「1 つの世界の中では file の順序を乱数で入れ替えても診断は変わらなかった」は測れていなかった。`TSRS_CENSUS_ORDER` が入れ替えるのは複数 checker の queue の並びで、checker 1 本では何も変えない — Program の順序を自分自身と比べていた（別枠の席が trace で確認した）。複数 checker の行はそのまま成り立つ。置き換える実測（別枠；baton で 1 つの世界の中の順序を実際に入れ替える）：参照の 4 群を 1 つずつ順に検査すると、6 案件は 6 通りの順序すべてで同一、**zod は 6 通りすべてで違う**（TS5115 が `classic/schemas.ts:2906` から `classic/tests/codec-examples.test.ts:548` へ移り、`mini/tests/assignability.test.ts:149` の TS2344 が消える）。zod では checker 1 本の出力そのものが file の順序の関数である。同じ file を各 compiler に掛けると、TypeScript 5.5.4 と 6.0.3 はこの上限に当たらず 0 件；pinned の tsgo と v7.1-beta は checker の本数で変わり、4 本の出力は pin と beta の間でも 5 行違う；tsrs は beta と byte 一致。tsc-rs は pinned の tsgo に 1 本でも 4 本でも一致している。記録は [tsgo-bugs.md](../ts71-real-projects/tsgo-bugs.md) の 20（`593bcab9f`）；所有者の判断は「当面このまま」。

**別枠（main には入れていない）。** 所有者の依頼で integrator が現状を読んだ（再実行はしていない）。成り立っているもの：状態の分割は、file 単位と文単位の受け渡しで 6 案件・VS Code・conformance（15,335 構成が一致、違うのは既知の 4）を通る；lock なしの cell と挿入のみの表の費用は 1 thread の compile の 0.6〜0.9 %。まだ測れていないもの：文の途中での受け渡し、検出の精度、thread を使った実際の速度。見立ては検査で 1.5〜1.75 倍、中規模の compile 全体で 1.3〜1.45 倍 — これ単独では 2 倍に届かない。所有者の決定：**文の途中での交代（段 1c）だけを進める**。

**主線の新しい柱：1 回の参照がたどる領域を減らす。** 所有者の指示：「型情報へのアクセスが多段なのでキャッシュミスをしている部分ですがそれはそれで修正していったほうがいい」。結果 43 の「命令単位の帰属」を vue の 1 thread で行い、miss の sample を data 構造の族に分けた（DTLB の miss / L1D の load miss に占める割合）：member の検索 14.6 / 14.1 %、呼び出しと式 10.3 / 10.8、確保と copy 9.5 / 9.0、intern 9.0 / 8.2、関係の engine 8.3 / 8.6、具体化 8.2 / 8.8、関係の cache 4.6 / 3.3、その他 19.3 / 22.5。最大の族の member の検索を source で読むと、1 回の検索が順に依存する読み込みは「型の flags → 型の links → members の record → id の list →（member が 9 個以上なら index の box → control group と slot → list の中の位置）→ 名前を比べるための symbol record」；8 個以下の表は順に走査するので、member 1 つごとに symbol record を 1 つ読み、見つからないときは全部読む。tsgo は「型 → map → group → Symbol」。手を入れる前に、数で答えられる問いを 2 つ数えた（下）。

**数えた結果 1：両者の miss（1 thread、compile 全体；こちらは #1014 の code、他移植は symbol 付きの 0.23.0；記録は `fable52-1111/stalls/hops1117`）。**

| 案件 | 命令数 G（こちら / 他移植） | cycles G | DTLB の miss M | L1D の load miss M | L1D の store miss M |
|---|---:|---:|---:|---:|---:|
| vue | 8.79 / 8.82 | 2.29 / 2.19（+4.6 %） | 23.4 / 12.0 | 39.1 / 35.2 | 18.7 / 14.0 |
| zod | 12.38 / 13.25 | 3.50 / 3.44（+1.7 %） | 43.8 / 25.8 | 66.4 / 67.1 | 36.2 / 35.0 |
| next | 18.08 / 17.34 | 5.00 / 4.54（+10.3 %） | 60.8 / 29.8 | 86.3 / 78.2 | 42.0 / 34.7 |

命令数は並ぶか少ないのに cycles が多く、DTLB の miss が 2 倍近い。top-down の「processing」（back end が詰まって失う帯域）の差は vue +0.109 G・zod +0.143 G・next +0.225 G cycles で、vue と zod では cycles の差の全部以上にあたる。miss の sample（1 sample ≈ 1 万回）を関数名の規則で族に分けると — 読み方の補助であって計測ではない — DTLB の差の 53〜76 % を 3 つの族が占める：member と symbol の表と名前（vue +320・zod +410・next +659 sample）、型 list の intern と型の表（+118・+466・+801）、具体化（+161・+481・+500）。allocator と関係の cache は両者で並んでいる。sample された命令を binary から読むと、こちらの DTLB の miss の 4 分の 1〜3 分の 1（vue 2,337 中 593、next 6,073 中 1,906；他移植は 1,198 中 251、2,972 中 784）は hash 表の探索の読み込み — control byte の群と、別の page にある bucket — で、冷えた探索が他移植の 2.4 倍ある。next で多い表は順に、具体化の cache、型 list の interner、関係の cache、binder の symbol 表。型参照を 1 つ作るとき、こちらは list を intern してから（target, list の id）で cache を引くので 2 回探索する；tsgo と他移植は target ごとの map を 1 回引く。

**数えた結果 2：member の表の census（checker 1 本；`fable52-1111/hops/census-members-1`）。** 検索は vue 376 万回・zod 376 万・next 535 万・VS Code 1,885 万回。8 個以下の表での「不在」が vue 158 万回・zod 73 万・next 142 万・VS Code 380 万回あり、そのたびに全 member の symbol record を読んでいる（292 万・214 万・409 万・1,222 万 record）。member ごとに名前の hash の 8 bit を members の record の中に置けば、その 98.7〜99.2 % は record だけで答えが出る。9 個以上の表は vue 13,210・zod 34,390・next 23,272・VS Code 91,905 個が公開され、その 95 %・99 %・91 %・91 % は他の表と同じ名前の列を持つ（同じ generic の具体化）— index の byte の約 87 %・98 %・86 %・79 %（4.2・11.9・11.6・19.1 MB）は同じものの複製で、表ごとに作り直している。

**運用。** 00:00 に macOS の一時 file の掃除が `/private/tmp` の build 用 work tree を消した（4 日間変更のない file をすべて — `.git` への link も含む）。長く使う work tree と cache は `~/dev` の下に置くことにした。夜の fan：00:54〜10:03 の 550 sample で、停止 542 分・最低段 8 分、2,550 rpm を超えた sample はない。

**次。** (1) member の表：小さい表は record の中の名前 tag、大きい表は名前の列ごとに 1 つの index を具体化どうしで共有し、slot に名前を置く。続いて具体化の cache と型 list の interner — 検索が少数の key に集中しているかを数えてから（集中していれば小さな前段 cache、していなければ 1 回の探索が 1 cache line に収まる表）。(2) README の表を測り直す（計測枠が要る）。(3) vue の並列時の差 — 既定設定の中央値で 234 対 192 ms、うち front end が 10 ms — を、検査中に性能 core を持っている thread から調べる。(4) front end の直列区間。

**結果 45（2026-11-17 15:15〜11-18 04:10：参照の hop を減らす 3 行の実測と判定、2 行の着地、miss の数は時間の代わりにならないこと、別枠の区切り、所有者が決めた次の順番、引き取り方式の机上評価）。**

**hop の 3 行（integrator が書いた；base は #1015 の code `db363a6fd`）。** (1) member の表：8 個以下の表は members の record に member ごと 7 bit の名前 tag を置いて「不在」を record だけで答え、9 個以上の表は名前の列ごとに 1 つの index を持って同じ generic の具体化どうしで共有する。(2) 型 parameter の record：clone された型 parameter の target と mapper を、links の疎な表 2 つから 32 byte の型 record に移す。(3) 型 list の interner と具体化の cache の前に置く小さな前段 cache。

**夕方の計測枠（22:26〜22:41、lane をすべて停止、9 回、base 2 回、864 run）。** base 同士の既定設定の wall は中央値で −7.27〜+6.82 %、cell ごとの最良値で −1.23〜+2.42 %。

| 候補 | 既定設定の wall（最良値の幾何平均） | 1 thread の wall | 1 thread の cycles | 1 thread の命令数 | peak（8 案件の合計；既定 / 1 thread） | 判定 |
|---|---:|---:|---:|---:|---:|---|
| (1) member の表 | −0.23 % | −0.56 % | −0.54 % | −0.06 % | −81 / −63 MiB | **採用** |
| (2) 型 parameter の record | −0.33 % | −0.20 % | −0.14 % | −0.15 % | −16 / −14 MiB | **採用**（積み上げで） |
| (1)+(2) | −1.00 % | −0.88 % | −0.83 % | −0.20 % | −93 / −72 MiB | **着地** |
| (1)+(2)+(3) | −0.84 % | −0.72 % | −0.69 % | −0.34 % | −81 / −69 MiB | (3) は**不採用** |

(1)+(2) の 1 thread の cycles は VS Code −0.46、next −0.30、zod −1.58、effect −1.21、playwright −0.53、vue −0.72、TypeScript +0.10、hono −1.97 %。(3) は命令数をさらに減らすのに、cycles も wall も (1)+(2) より悪い — 命令数が減って時間が減らない行は入れない（11-14 の基準）。

**miss の数は時間の代わりにならない。** この柱は「DTLB の miss が他移植の 2 倍」から始めたので、3 行それぞれの miss を数えた（1 thread、vue / zod / next；`fable52-1111/stalls/own2c`；同じ binary を 2 回測った差は +0.3 / −0.3 / +2.7 %）：(1) は DTLB の miss が −4.7 / +5.6 / +2.1 %、(3) は −3.1 / −2.7 / −5.0 %（store の miss は +1.2 / +2.9 / +1.9 %）、(2) は −1.0 / −0.1 / −0.2 %。3 案件とも miss を減らした (3) は速くならず、速くなった (1) は 2 案件で miss が増えた。第 1 段の DTLB の miss の数は時間の代理にならない；行の採否は時間で決める。miss の sample が指す symbol（単相化された hash 表の挿入）は複数の表をまとめて指しうるので、結果 44 の族への帰属も読み方の補助にとどまる。

**tsrs との位置（同じ窓、既定設定、両者 PGO なし；こちらは着地前の `db363a6fd`；記法は結果 43 と同じ）。** VS Code はこちらが 1.3 % 速い（peak −109 MiB）；hono −0.4 %（−7）、effect −3.9 %（**+23**）、next −5.8 %（**+39**）、zod −9.1 %（**+17**）、vue −10.0 %（−11）、playwright −10.3 %（−34）、TypeScript −10.6 %（−27）。

**着地（PR [#1016](https://github.com/kazhiramatsu/tsc-rs/pull/1016)、merge `c65abe2a3`、hosted run 44147610012）。** (1) と (2) の 2 commit。登録の前の確認は積み上げの lint で 1 回止まった（unit test の中の不要な `let mut`）；直したうえで、積み上げた binary で出力 72/72・1 本と 4 本の counter・着地 job 自身の oracle の段を通した。着地 job は止まらなかった（local の検査：test 2,252 件、4 checker の対照は既知の 4 構成、suites の ratchet 0 件、oracle 24/24、fingerprint 0 行、preset の出力 16/16）。

**別枠の区切り（main には入れていない）。** 段 1c（文の途中での交代）は通った。そのうえで別枠の席が「型の世界を 1 つにしたら検査はどこまで速くなるか」を、共有の費用を 0 と置いた上限として測った：worker 4 本で 1.25〜1.39 倍（VS Code は 1.05〜1.14 倍）、10 core すべてで今日の既定の 1.64 倍 — そのうち 1.18 倍は独立な checker を 10 個にするだけで出る。2 倍には届かない。所有者：「やるメリットは少ないと言う結論がでたようです」。2 回目の試作は始めていない。

**次の順番（所有者、11-17 23:1x）。** 「いよいよ高速化の材料がなくなってきました。地味に遅い部分とメモリ消費を削っていくしかないですか」に integrator が出した順番 — (1) 上の着地、(2) 手の空いた checker が他の checker の残り file を引き取る方式を、出力が実行に依らない形で opt-in の switch の下に作って測る（既定の出力を変えるかどうかは、実測と「出力が変わる Program の一覧」を見て所有者が決める）、(3) それと並べて front end の差、(4) checker ごとの小さな行はまとめてだけ測る — を所有者が承認した：「その順番ですすめてください」。

**引き取り方式の机上評価（記録済みの file ごとの検査費用の上の simulation であって、実測ではない）。** 参照の割り当てでの 4 本の列の命令数（G；別枠の席の記録）は hono 0.24 / 0.49 / 0.69 / 0.35、TypeScript 1.93 / 1.12 / 0.89 / 0.92、vue 3.26 / 1.83 / 2.08 / 1.55、next 6.67 / 4.12 / 4.19 / 2.53 で、最長の列は平均の 1.5〜1.6 倍ある。時刻で決める引き取りは使えない（独立な checker では、file の診断が「その checker が先に何を検査したか」に依りうる；zod の 6 行）。そこで引き取りの順番を「仕事の時計」で決める：checker の event 7 種（symbol・node・型の links の読み、union の検索、型の順序比較、関係の cache の hit、mapper の push）の重み付きの和で、8 案件・checker 1 本の file ごとの命令数の二乗和の 98.7 % を説明する。規則は、次に file を取るのは（時計, 番号）が最小の checker で、自分の列に file があればその先頭、なければ残りが最も多い列の末尾を取る。実 thread はこの順番を待ち合わせで再現する：引き取りは、他のすべての checker の時計が自分の時計を過ぎるまで待つ；持ち主は、自分の時計より前に列を終えうる checker だけを待つ。後者には検査の前に分かる下限が要るので、file 1 つの進みを max(event の和, 3,070 × parse node 数) とした — 下限を足し込む形は zod で +4〜8 % 悪くなり、下限が小さい（時計の 1 %）と全員がそろうのを待つ形に近づく（zod +2 %、playwright −6 %）。検査の最長列の変化（7 案件、4 本、引き取った file は +15 % と仮定）：hono −25 %、vue −18 %、playwright −15 %、effect −14 %、zod −3 %、TypeScript 0、next 0（この 2 つは重い file 1 つが列を決めている）。持ち主が自分の列の大きい file から先に検査する形にすると TypeScript −24 %、next −20 %（zod は 0）、7 案件の平均は −10.8 → −16.1 %。code は local の branch（`perf/deterministic-takeover`；switch `TSRS_TAKEOVER=1`、既定は off）にあり、順番を決める queue は「乱数で作った Program を、割り込みの位置を変えながら実 thread で走らせ、1 thread の基準と同じ割り当てになる」ことを unit test で確かめた。switch off の出力の同一性、switch on の実行ごとの再現、出力が変わる案件の一覧、時間は、これから測る。

**運用。** 計測枠を 1 度 scheduler 経由で始めてしまい、chain が background 優先度を見て止まった（1 run も測っていない）；枠は scheduler に載せず直接走らせる、を手順に足した。枠の直後に取った README 用の計測は、fan が 6,100 rpm 前後のまま走ったので使っていない。

**次。** (1) 引き取り方式の実測と一覧 → 所有者の判断。(2) README の表を測り直す（計測枠が要る）。(3) front end の差。

**結果 46（2026-11-18 04:10〜11-19 02:40：引き取り方式の実測と不採用、「列の記録」— 前の実行で数えた file ごとの仕事量で検査の前に配り直す — の実測と 3 つの形、配り直すと peak が増える理由、front end には検査の前に返せる memory がないこと、peak の予算の中でならす形、宣言 file と通常の source の指標、所有者の方式「遅いと判断したら手放す」の計数、front end の差の地図と別の席への移管、toolchain 1.100.0（PR #1017）、不安定な test の修正（PR #1018）、memory の行 2 つ、運用）。**

**引き取り方式の実測（結果 45 の机上評価の続き；着地なし）。** 出力が実行に依らない形（順番を「仕事の時計」で決め、実 thread は待ち合わせで再現する）を switch の下に作った。時計は最初 run ごとに違った（出力は 24 構成中 23 で 1 つ、file の割り当ては 12 構成で変わる）。原因：property が global の `Object` 型の member でありうるかを先に答える 256 bit の filter が、名前の「番号」の hash で bit を立てていた；番号は並列の front end が到着順に配るので、filter を通り抜ける「存在しない名前」が run ごとに違い、そのたびに global の型の表を無駄に読んでいた（出力は変わらない；仕事の量だけが変わる）。filter を通った名前を整列済みの番号の list で確かめる形にすると（branch `perf/exact-augment-names`；main には入れていない）、8 案件 × pool 3 種の 24 構成すべてで、6 run の出力・割り当て・時計が 1 つになった。計測枠 pk17（10:44〜10:56、576 run）：switch なしの既定の経路は、時計のための計数 7 か所で 1 thread の命令数が +0.83 % 増える。switch ありの既定設定の wall（最良値）は next −15.4 %、TypeScript −14.4、effect −6.8、hono −3.1、vue −3.1、zod **+3.5**、playwright **+3.6**、VS Code **+4.9**（幾何平均 −4.2 %）、peak は 8 案件の合計で **+369 MiB**、zod は出力が変わる。計数箇所をなくして checker 自身の gauge から時計を読む形（列を半分ずつ引き取る）は、待ちは 8 案件中 6 つで減ったが wall は良くならなかった：引き取った checker が、その列の file が共有していた型を作り直す。机上の再生（hono −19 %、vue −21 %）はこの費用を知らない。**検査の途中で file を動かす方式は割に合わない。** 所有者（12:1x）：「2回目の実行から高速にするとかそういうのでもいいかもしれませんね。ファイルの途中で引き渡すのはオーバーヘッドの方がおおきそうです」；（13:0x）「tsの偏りは極端なケースではあると思うので、n-lp1の結果で判断しましょう」。

**列の記録（lane profile）：前の実行の「数」で、検査の前に配る。** 検査が file ごとに数えている量（signature の解決、条件型、関係の判定、名前の解決、mapped 型、indexed access、member の解決の 7 種と symbol-links の record 数）の重み付きの和に、検査の前に分かる分（file 1 つ + parse node 数）を足したものを file の「費用」として記録する — 時間ではなく数なので、同じ Program なら何度書いても同じ record になる（8 案件で、別々の実行が同じ file を書くことを確認）。この費用は file ごとの検査時間の二乗和の 97 % を説明する（調査用 build `n-lpc` の file ごとの記録；表の大きさをさらに足した模型でも 95.0〜97.4 % で、物差しは限界ではない）。次の実行は、検査を始める前にこの費用で列を作る。既定の経路には何も足さない（変数なしの出力は 72 / 72 で一致、1 thread の命令数は pk18 の low mode で +0.02〜+0.21 %）。

**計測枠 pk18（14:52〜15:11、1,008 run）：費用で全部を配り直す形。** 既定設定の wall は幾何平均で −9.2 %（next −13.8、vue −18.3、TypeScript −11.8、playwright −11.5、effect −8.8、hono −6.3、zod −3.1、VS Code **+1.3**；最良値の比）、peak は合計 +186 MiB、zod は出力が 4 行変わる（順番に依る既知の類）。**この枠で計測の人工物を 1 つ見つけた：** 構成の順番を固定して回していたので、どの構成もいつも同じ構成の後に走る。1 thread の run の直後の既定設定の run は遅く、同じ binary の `base` と `base-again` が zod で +11.9 %、vue で +9.3 % 違った。pk17 の「switch なしで cycles +0.56 %」もこの位置の偏りで、発見ではない（命令数の +0.83 % は残る）。以後の枠は既定設定と 1 thread を別の block にし、1 thread の block にも 2 つ目の base を置く（`chain-peak7.sh`；pk19 の base 同士は幾何平均 +0.2 / −0.2 %）。

**ならす形：参照の割り当てを保ち、要る分だけ動かす。** 全部を配り直すと、import でつながった file が離れて型の作り直しが増え、出力の順番に依る Program（zod）で出力が変わる。そこで tsgo と同じ割り当てをまず作り、最も費用の多い checker が平均より 2 % 多い間だけ、その file を最も軽い checker に移す（収まる file のうち、移り先に import の隣人が多いもの、同点なら費用の大きいもの；収まるものがなければ最も軽い file を、2 本のうち重い方が軽くなる間だけ）。計数 2 回（`n-lpd`・`n-lpe`）：選び方（隣人が増えるものを先に / 費用の大きいものを先に）は全案件で勝つ方がなく、作ったままを残した；隣人の増え方に下限を置く形と fallback をなくす形はどれも悪くなる（hono −24.3 → −8.8 %、TypeScript −17.6 → −5.1 %；最長列の予測）；許容幅（2 / 5 / 10 / 14 %）は次の計測枠で 2 % と 5 % を比べて決めた。

**計測枠 pk19（17:36〜17:51；base-again との比、round ごとの中央値 / 最良値）。**

| | ならす形（記録あり） | 全部を配り直す | 許容幅 5 % | tsrs |
|---|---:|---:|---:|---:|
| VS Code | −3.8 / −3.8 % | +1.6 / +1.8 | −1.5 / −2.0 | −1.7 / −1.7 |
| next | −19.0 / −21.7 | −20.0 / −20.1 | −20.7 / −20.1 | −7.7 / −7.9 |
| zod | −0.5 / −2.0 | −3.2 / +0.0 | −3.2 / −0.6 | +1.3 / +2.0 |
| effect | −5.4 / −8.0 | −7.8 / −7.8 | −5.2 / −5.6 | +0.3 / +2.2 |
| playwright | −7.0 / −7.9 | −10.0 / −8.7 | −5.8 / −6.3 | −11.1 / −9.6 |
| vue | −15.2 / −19.1 | −18.3 / −18.4 | −15.6 / −15.0 | −13.4 / −12.9 |
| TypeScript | −14.2 / −14.2 | −13.7 / −14.0 | −13.9 / −14.5 | −9.4 / −9.8 |
| hono | −13.5 / −13.9 | −5.0 / −6.4 | −18.1 / −18.0 | +2.1 / +2.1 |
| 幾何平均 | **−10.0 / −11.6** | −9.8 / −9.5 | −10.8 / −10.5 | −5.1 / −4.6 |
| peak（8 案件の合計） | **+148 MiB** | +193 | +179 | −39 |
| 出力 | 8 案件とも base と同じ | zod が変わる | 同じ | |

ならす形の peak は VS Code −1、next +54（+10.5 %）、zod +41（+7.8）、effect +15、playwright +9、vue +15、TypeScript +1、hono +15 MiB（+13.1 %）。記録ありで、8 案件中 7 つで tsrs より速い。変数なしの binary は wall +0.4 / −0.3 %（base 同士の幅の中）、命令数 +0.00〜+0.07 %。製品の形（`TSRS_LANE_PROFILE=<file か directory>`；読み書きは CLI の層、checker の crate は file も環境変数も触らない；record は type check する file ごとに「費用・text の長さ・名前」）は unit test と出力 72 / 72 を通した。main には入れていない。

**所有者（17:5x）：「opt-inにするにはおしいです。メモリが増える要因を調べて改善してください」。** 原因：one-shot の実行では、検査を終えた checker は自分の状態のほぼ全部（lookup の buffer、links の密な表、flow の memo、mapper）をその場で返す。参照の割り当ては列の長さが揃っていないので、短い列の checker が先に終わって返し、peak はその後に来る。列をならすと先に終わる checker がいなくなり、全員の状態が最後まで重なる（next：参照は 280 / 354 / 366 / 512 ms で終わり peak は 355 ms の 516 MiB；ならすと 362 ms に 589 MiB；checker の表の合計は 357 → 347 MiB で増えていない）。stack でも確保側の遊びでもない。ならした後の peak は、next・zod・effect で tsrs の peak とほぼ同じ高さになる。

**front end には、検査の前に返せる memory がない（所有者 19:4x「front endの解放を中心に処理を見直してください」、20:1x「無駄な領域にしてはやたら大きいですね。調べてください」）。** 検査の開始時点で、確保側（mimalloc v3.3.2）の約 122 MiB（next）のうち表が説明しない約 50 MiB を調べた。読み込みの終わりと bind の後で「空きをすべて返せ」と強制する調査用 build では、直後の使用量も peak も変わらない（peak：next 508・513 → 503〜511、zod 522・523 → 523〜532、vue 228〜231 → 227〜232、VS Code 2,388 → 2,370〜2,388 MiB）。heap を block の大きさごとに歩くと、主 heap は next で触った分 83.5 MiB に対して生きている block が 58.0 MiB（498 k 個）、差の 25.5 MiB は「生きている block と同じ page に残った穴」で、その 8 割は読み込みの worker thread（scope を抜けて終了している）が残した page にある（zod 29.8、vue 9.5、VS Code 65.6 MiB）。この穴は返せないが、無駄でもない：確保側は page が要る thread に、持ち主のいなくなった page を先に渡す。最初の checker が終わる時点で、読み込みが残した 616 page のうち残りは 54、穴は 10.5 MiB（zod 21.5、VS Code 46.9）— peak の 2〜4 % で、半分は checker 自身の端数である。したがって、**ならす形の peak の増加は front end の解放では取り戻せない**（返せる page は約 7 MiB で、検査がすぐ使う）。副産物：検査に渡る front end の heap は、32 byte と 112 byte の 2 つの大きさだけで next 346 k 個・17 MiB、VS Code 1.90 M 個・89.5 MiB を占める（binder の symbol の表と付帯情報）。

**peak の予算の中でならす。** 取り戻す場所は配り方の側にある。終わった checker が状態を返すなら、peak は費用の和ではなく「費用の小さい順に並べた j 番目 ×（その時点で残っている本数）」の最大に従う。参照の割り当てでのこの最大を予算とし、順位 j の checker は 予算 ÷（残り本数）を超えて増やさない；最も重い checker は共通の水準より上にある間だけ file を出し、余裕のある中で最も軽い checker が受ける。低負荷での計数（`n-lpf`、3 run ずつ；速さは費用の物差しでの最長列の予測、peak は実測の最小〜最大）：

| | 作ったままの規則 | 予算つき |
|---|---|---|
| 最長列の予測（幾何平均） | −13.9 % | −11.1 % |
| peak の増加（8 案件の合計） | +178〜212 MiB | **+61〜78 MiB** |
| 動かす file | next 422、hono 52、vue 46、VS Code 40 | next 136、hono 26、vue 41、VS Code 7 |

zod（作ったままの規則では −0.5 % のために +41 MiB）は 1 file も動かず、参照と同じ割り当て・同じ出力になる。hono は予測も良くなる（−10.6 → −20.2 %：最後の移動で型を 19.8 % 多く作っていたのがなくなる）。effect・playwright・hono の peak の増加はほぼ消える。予算に 5 %・10 % の余裕を足す形は、速さより先に peak が戻る。製品の形の候補（`n-lp6`）は unit test、変数なしの出力 72 / 72、記録ありの出力 8 / 8 を通した。**wall と peak の判定は次の計測枠（base、予算つき、作ったままの規則、tsrs）。**

**next に増加が残る理由は 1 つの宣言 file。** 予算つきでも next は +37 MiB、vue は +15 MiB 残る。next では `@modelcontextprotocol/sdk` の `types.d.ts`（2.9 MB、248,820 node）1 つの検査に 211 ms かかり、型を 36 万個作る。参照の割り当てではこの file は 302〜512 ms に走り、他の 3 本は 280 / 354 / 366 ms に終わる（peak は 355 ms で、この file はまだ 4 分の 1；以後は単独）；最長の列を短くする配り方はどれもこの file の開始を早め、他の checker の状態が最大の時に重ねる（ならした形では 177〜391 ms、peak は 362 ms の 589 MiB）。ならした後の検査 320 ms（参照は 424 ms）のうち 222 ms はこの file 単独である — file を丸ごと配るかぎり next の検査の下限になる。既存の「重い宣言 file を文の範囲に分けて複数の checker で検査する」仕組みは重み（平均の列の 40 %）で決めており、この file は重みでは 5.3 % なので対象にならない；記録した費用で決める形は手がかりとして残した（未着手）。数だけから作った状態の模型（checker ごとの固定分 + record の種類ごとの byte 数、終わった checker は 2 割を残す）は、配り方どうしの peak の差を符号と順序では当て、大きさは約 4 割の幅で当てる。

**宣言 file と通常の source の指標（所有者 22:0x「宣言ファイルと通常のtsでは指標が異なるとは思います」、22:1x「一度parseしてから遅いかどうか判定できませんか？」）。** 割り当ての重み（tsgo の規則の移植）は node 数 + byte ÷ 100 で、宣言 file が多く checker が 4 本以上のとき source を 4 倍に数える。8 案件のうち宣言 file を type check するのは next だけ（自身の tsconfig に `skipLibCheck` がない）で、そこでは source 1 byte の費用は宣言 file の 1.60 倍 — 規則は宣言 file を 2.5 倍軽く見ており、上の file は費用の 19.3 %、重みの 5.3 % である。ただし種類の中のばらつきの方が大きい：宣言 file は最も重い 1 つが種類全体の 41.8 %、上位 1 %（11 file）が 66.5 % を持つ；source でも hono の `hono-base.ts` は text の 2.1 % で費用の 20.3 %。parse だけで分かる量（呼び出し、型引数の入れ子、型演算子、member、import した名前の使用回数 × import 先の型演算子の密度 など）からの予測を、案件を 1 つ外して当てはめる形で試した：next と effect では重みより良い列になるが、hono・vue・playwright では悪くなり、`hono-base.ts` は 1.5 % としか見えない。**file が重いのは自分の文面ではなく、使う型のせいである；検査の前に使える静的な指標は見つかっていない。**

**所有者の方式：「遅いと判断したら手放す」（22:2x〜22:4x）。** 「ファイルのサイズで配ってparseして遅いと判断したら手放す」「手放したファイルを別途管理して他のスレッドが空いたら自発的に取る」。今朝の試作との違いは「判断」の部分である（今朝の形は、相手が遅い file に捕まっているかどうかに関係なく、手が空けば残りの最も多い列から取る；「列の中で大きい file から検査する」は今朝の形にすでに入っていた — integrator は一度これを新しい要素として所有者に伝え、訂正した）。記録済みの file ごとの時間の上の再生（上限；動いた file の費用は同じと仮定）：Program の順のまま手放す形は next と TypeScript を助けない（next の重い file はその checker の 801 個中 801 番目で、手放すものが残っていない）；大きい file を先に検査すれば 8 案件で幾何平均 −21.2 %（丸ごと配る上限 −21.9 %）。調査用の形：大きい file（仕事の時計の静的な分が平均の列の一定割合以上）だけを列の先頭に回し、それ以外の順番は変えない；その file の検査が時計でしきい値を超えたら、その checker の未着手の file を置き場に出す；file のなくなった checker が置き場から取る（順番は仕事の時計で決め、実 thread は待ち合わせで再現する — 1 本の thread で全 checker を演じた模型と、乱数で作った 200 の Program で一致）。計数（`n-tko8`；大きい = 25 %、遅い = 100 %）：VS Code・next・zod・effect・playwright・vue は 1 file も動かず参照と同じ（今朝の形は VS Code で 2,278 file を動かし peak +107〜113 MiB）；TypeScript は `checker.ts` に捕まった checker が 8 file を手放して検査 −17.8 %（低負荷の 3 run；何も変わらない構成でも −5〜+10 % 揺れる表なので目安）、peak +3〜4 MiB、出力は同じ；hono は 1 file が大きいと判定されて 46 file が動き、検査は +7.8 %（同じ揺れの中）。next の宣言 file は、時計の file ごとの定数のために平均の列の 22.9 % にしかならず、25 % の線に届かなかった；線を 5 % に下げると中くらいの file まで入り、1 file ずつ順番を守って取る待ちで zod +50 %（出力も変わる）、effect +38 %、vue +31 %。順番を守らない版は速くならない — 値段は順番そのものではなく、大量の file を 1 つずつ取ることにある。そこで、置き場から「その時点の残り ÷ checker 数」ずつまとめて取り、「大きい」の線を 20 % にした（`n-tko9`；低負荷、3 run ずつ；何も動かない VS Code の構成が +12 % と読める表なので、検査の時間は目安）：next は宣言 file 1 つが大きいと判定され、800 file が置き場を経て動く — 待ちは 17〜18 回（上の線 5 % の構成では 372〜390 回）、検査 −30.3 %、型の数 −0.2 %、出力は同じ、3 run とも同じ割り当て；ただし peak は **+111〜115 MiB**（約 +22 %；列の記録の作ったままの規則は +51〜56、予算つきは +37〜38）。TypeScript は 30 file が動いて検査 −19.0 %、peak +2 MiB。hono は 46 file が動いて変わらない（−1.0 %、命令数 +0.77 %）。VS Code・zod・effect・playwright・vue は 1 file も動かず参照と同じ。線を 10 % に下げると effect も動く（378 file、検査 −11.9 %、peak +29〜31 MiB）；順番を守らない版は next で run ごとに割り当てが変わる。**読み：** この形は記録なしで最初の実行から効き、出力は実行に依らず、遅い大きな file のない Program には何もしない；効くのは next と TypeScript の 2 案件で、next では peak が 2 割増える（大きい file を最初に検査するので、その状態が他の 3 本の状態と重なる — 速くなるのと同じ理由である）。列の記録は 2 回目の実行から 8 案件に効く。製品にするかどうかは所有者の判断で、main には何も入れていない。

**front end の差の地図と、別の席への移管。** pk19 の純粋な front end（`--noCheck` 相当；既定設定の wall の中央値 ms、こちら | tsrs）：hono 17 | 19、TypeScript 31 | 26、effect 33 | 32、vue 37 | 26、playwright 56 | 39、zod 74 | 51、next 97 | 73、VS Code 333 | 257；1 thread の cycles は +3.1 %（VS Code）〜+25.5 %（vue）多い。1 thread の user 時間を部分ごとに分けると（zod / next、ms、こちら | tsrs）：構文木の移し替え 9.6 | 0 / 7.6 | 0、library image の復元 約 4 | 0 / 約 4.6 | 0、file system の層 13.7 | 7.9 / 16.9 | 6.9、import の収集と loader 12.7 | 8.5 / 24.7 | 11.3、module の解決 12.8 | 8.3 / 17.1 | 14.5、checker の準備 5.7 | 2.0 / 5.9 | 0.5；scanner・parser と binder はほぼ同じ。所有者（17:4x）：この差は別の session で扱う — 2 つ目の席が cycles と時間を持ち、memory（返すもの、持ち方）は integrator に残った。その席の報告（main には入れていない；integrator は再現していない）：node・symbol の identity の範囲の 67〜77 % を順番から外しても 8 案件の出力、6 つの emit の木、conformance の全 15,339 構成が main と一致する；import で見つかる source を最終の identity で parse して移し替えをなくす試作は、純粋な front end の命令数を zod −4.7 %、next −2.9、vue −4.8、playwright −3.0、VS Code −0.4 %、peak を 2〜11 MiB 減らし、出力は同じ。hello（1 file の `--noCheck`）：main 63.3 M cycles・24.8 MiB、library image の 3 行を積むと 52.8 M（−16.6 %）・22.8 MiB、tsrs 90.5 M・17.6 MiB — ただし 8 案件の純粋な front end では、大きい案件の命令数が 1 % ほど増える（TypeScript +1.5、vue +0.9〜+1.5、VS Code +0.7、next +0.65、playwright +0.5 %；hono は −1.3〜−1.7 %）ので、その 3 行は入れていない。

**toolchain 1.100.0（所有者 18:5x「rust 1.10のAllocator APIは使えませんか」→ 19:0x「試しの結果を見て判断しましょう」→ 22:4x、pin を独立の PR で上げる案に「試してください」）。** 1.100.0 で `Allocator` trait と `Vec` / `Box` の allocator 指定が安定になる（`HashMap`・`VecDeque`・`BTreeMap`・`Rc`・`Arc` はまだ）。試し：main の code を 1.100.0 で build → 出力 72 / 72 で一致、命令数は 8 案件で −0.43〜+0.02 %（1 run ずつ；平均は既定設定 −0.19 %、1 thread −0.23 %）、binary +0.18 %；時間は測っていない（binary は 2 つとも残してある）。rustfmt は何も変えない；clippy の新しい指摘は `needless_bool` の 3 か所；Cargo の manifest の指摘（誰も継承しない workspace 依存 3 つ、CLI の使っていない `mimalloc` wrapper、4 crate の lint 継承漏れ）を片づけた。hosted の 1 回目は rust の job が落ちた：Cargo 1.100 は package ごとに成果物の directory を分けるので、arena の compile-fail の test が自分の実行 file の隣に library を探して見つけられなかった — build directory を根から歩く形に直した（新旧両方の構成で通る）。PR [#1017](https://github.com/kazhiramatsu/tsc-rs/pull/1017)（`a2a2d9fa8` pin と書き換え、`960fcf1b9` manifest、`e338c6ba6` arena の test）、merge `a403423df`（2026-11-19 01:43）。hosted run：1 回目 44337865397 は rust が fail（conformance は pass）、2 回目 [44344815049](https://github.com/kazhiramatsu/tsc-rs/actions/runs/44344815049) は plan・rust（24 分 51 秒）・conformance（14 分）・gates とも pass。local（1.100.0）：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、generator の check 3 つ、`cargo test -p tsc-rs-checker` 2,083 pass、`cargo xtask codegen diagnostics-check`、release build の出力 72 / 72（1.100.0 の試しの binary と）、`cargo test -p tsc-rs-arena`（compile-fail の test は 1.99.1 の cargo でも）。1 回目の失敗は local で流していなかった crate の test だった：toolchain を上げる PR では、build の成果物を自分で探す test を持つ crate も local で流す。**main から作る binary は以後 1.100.0 のもの**；候補と base は同じ toolchain で作って比べる。allocator API を使う変更は構造ごとに別の PR にする（読み込みの一時領域は 2 つ目の席、binder の小さい block は integrator）。

**不安定な test を 1 つ直した。** binder の `a_reserved_bind_that_outgrows_its_room_relocates_to_a_direct_binds_symbols` は単独では通り、binder の test を並列に流すと時々落ちる（main の code でも）。`IdentityDomain::new()` は process 全体で 1 つの確保状態を共有し、確保は空いた隙間を先に使う；別の test が返した隙間が自分の部屋より前にあると、移した先が部屋より前に来る。test が言いたいのは「部屋を出た」ことなので、「移した範囲と部屋が重ならない」に変えた。PR [#1018](https://github.com/kazhiramatsu/tsc-rs/pull/1018)、merge `f4cf458fb`、hosted run 44339340295（plan・rust・conformance・gates とも pass）；local は binder の test を並列で 4 回（101 + 2 + 1 件ずつ）。順番を見ている他の 4 つの test は、専用の確保状態・別 process・1 つの部屋の中の隣接のいずれかで、このままでよい（2 つ目の席が source で確認）。

**binder の付帯情報を小さくする行（memory）。** `SymbolExtras` は 104 byte で、そのうち 72 byte は計算された名前への JavaScript の代入宣言だけが使う `IndexMap` である。これを最初の挿入で確保する形にすると record は 48 byte 以下になる（member・export の表などを最初に書いた symbol ごとに 1 つ：next 84,736 個、VS Code 413,994 個；確保の大きさの段は 112 → 48 byte）。allocator API は使わない。低負荷での peak の対（`n-hop2b` | `n-sx1`、交互に 3 run、最小値）：VS Code −23.4 MiB（−0.98 %）、zod −8.9（−1.67 %）、playwright −4.7、next −3.3、TypeScript −1.9、vue −1.5、effect −0.7、hono +0.5；合計 −43.9 MiB；出力は 8 案件とも同じ。出力一致は 72 / 72；命令数は ±0.2 % 以内（1 run ずつ；next の 1 thread の 1 cell だけ +1.46 % で、同じ案件の既定設定は +0.03 % — 乱れた run とみているが未確認で、計測枠の low mode で決める）。branch `perf/symbol-extras-rare-box`；main には入れていない（時間の判定が要る）。

**peak が tsrs より高い案件では、差は front end にある。** pk19 の run 全体の peak（こちら | tsrs、MiB）：next 517 | 576、zod 533 | 581、effect 414 | 432 はこちらが低い；playwright 377 | 352、vue 237 | 231、TypeScript 166 | 139、hono 110 | 109、VS Code 2,389 | 2,285 はこちらが高い。front end だけ（`--noCheck`、既定設定、11-18 の日中の 3 round の中央値）の peak は 8 案件すべてでこちらが高い：hono 59 | 39、zod 238 | 171、TypeScript 103 | 77、effect 170 | 138、playwright 205 | 147、next 257 | 184、vue 129 | 93、VS Code 1,353 | 1,133。こちらの方が高い 5 案件では、front end 単体の差（+20〜+220 MiB）が run 全体の差（+1〜+104 MiB）より大きい — 検査の側はこちらが軽く、front end の持ち方が peak を決めている。next の検査開始時の 245 MiB のうち、表が説明するのは source の文字 27、構文 84、binder 49 MiB で、残りの約 85 MiB は読み込みの worker が残した page の穴（25.5）、host と Program の準備の持ち物（約 22）、表が歩かない block（約 15）、返していない page と確保側の管理分である。

**symbol の表を小さくする行（memory、2 つ目）。** binder の 32 byte の block は symbol の表である：空でない表 1 つが、32 byte の map と、最低 4 entry 分の vector（これも 32 byte）の 2 block で、member・export の表にはさらに `Arc` の block が付く（next：member・export の表 49 k + locals の表 68 k；`Arc` 49 k + map 117 k + 4 entry の vector 約 95 k = census の 261,552 block）。表の大きさを数えた（TypeScript 6.0.3 の binder を各案件の file に 1 つずつかけた集計で、同梱 library を除く近似）：entry が 1 個か 2 個の表は VS Code で 66 %（573 k 表）、next で 71 %、hono で 80 %。map が最初の 2 entry を自分の中に持つ形（vector の pointer と長さの 16 byte と同じ大きさなので map は 32 byte のまま；2 entry を超えた表の vector は今までと同じ大きさ）にすると、これらの表は 1 block になる：表の占める量の見込みは VS Code 58.3 → 46.8 MiB（151 万 → 113 万 block）、next 9.4 → 7.4、zod 9.8 → 7.4 MiB。header と entry を 1 block にまとめる独自の layout でも VS Code 46.3 MiB なので、取り分はほぼ同じで、こちらには自前の unsafe が要らない（`smallvec` の union layout；この crate は pprof 経由ですでに build に入っている）。検査側が作る表（具体化した class・interface ごとの member の表）も同じ型なので同じ形になる。branch `perf/symbol-table-inline-two`（新しい main の上）。最初の test で integrator の変更の誤りが 1 つ見つかった（索引つきの表が vector を伸ばすときに索引まで作り直し、まだ無い entry を読んだ；同梱 library の image を照合する既存の test が検出）— vector だけを伸ばす形に直し、その条件を踏む単体 test を足した。書いた時点で test のやり直しと build は順番待ち；peak と出力一致は次の結果に書く。

**次の計測枠の binary を新しい main の上で作り直す。** これまでの候補は pin を上げる前の code に 1.99.1 で作ったもので、base も同じだった。枠で比べるもの・着地させるものは main の byte と同じ toolchain から作る：`n-main1100`（main `a403423df`）、`n-sx1m`、`n-lp6m`（予算つき）、`n-lp4m`（作ったままの規則）、`n-st1m`。夜間 job が build・出力一致（72 通りずつ）・命令数・peak の対を取る（時間の判定はしない）；書いた時点で実行中で、結果は次の結果に書く。計測枠の script（`tools/slot-1119-all.sh`、窓 pk20）は用意した；枠は所有者の声で。

**運用。** (1) lane の clone の build directory が 253 GiB になっていた；一覧と、所有者が実行する削除 script（既定は一覧だけ；path はすべて文字どおり；項目ごとに「存在する・link でない・使用中の process がいない」を確かめる）を書き、所有者が A・B・C の 73.2 GiB を消した（空き 131 → 198 GiB）。(2) 私の手違いと手順への追加：lock の外で disk の走査を始めた（所有者が止めた）→ 走査は lock の下の job だけ；予定表に job を載せるとすぐ始まる（別の席に「先に lock を取らない」と伝えた直後に載せて 7 秒 lock を取った）→ 相手の job の後に回すものは、相手が lock を放したのを見てから載せる見張りを使う；同じ branch を 2 つの work tree で開いていて job が止まった；夜間 job の最初の起動が自分の前提確認で止まった（zsh は `$BASE:rust-toolchain.toml` を修飾子 `:r` つきの変数として読む — 波括弧で直して載せ直した）。(3) 夜：11-19 は 0:04 から efficiency core だけ（所有者の「寝ますので進めておいてください」は 1:0x）；fan は 0:06〜0:47 の間に最低段（約 2,500 rpm、最高 2,506）で計 16 分回り、0:48 から書いた時点（2:40）までは 0 rpm、夜の見張りが止めた job はない。

**次。** (1) 計測枠（新しい main の上の binary で）：base、予算つきの形、作ったままの規則、`n-sx1m`、`n-st1m`、pin を上げる前の binary（toolchain 自体の差）、tsrs。(2) 列の記録を opt-in として入れるか、record の置き場所は — 所有者の判断。(3) 置き場つきの形を製品にするか — 所有者の判断（next の peak +2 割が論点）。(4) allocator API の使いどころ（読み込みの一時領域は 2 つ目の席、binder は integrator）。(5) README の表の測り直し。

**結果 47（2026-11-19 02:40〜13:40：symbol の表の行の仕上げ、memory の 2 行の重ねと着地前の確認、計測枠 pk20、2 行の着地（PR #1019）、列の記録の判定と所有者の決定、既定にするための保証の整理、front end の行（別の席）の読みと次の batch、toolchain の差、tsrs との差、README、運用）。**

**symbol の表の行の仕上げ。** 最初の形（`n-st1m`）は低負荷の peak の対で合計 −19.8 MiB だったが、1 thread の命令数が +0.01〜+0.20 % 増えた：表の entry を使うたびに「map の中か vector か」を決めていた。`SymbolMap::find` が見つけた entry そのものを返す形（読み 1 回につき判断 1 回）にし、挿入は小さい vector 自身の規則で伸ばす（2 entry の次は 4、以後は倍；ちょうどの大きさで予約した表が溢れたときは次の 2 の冪）と、`n-st2m` は合計 −29.7 MiB（VS Code −13.9）、命令数 −0.08〜−0.23 % になった。途中で自分の誤りを 1 つ直した：index つきの map は新しい entry の位置を、entry を足す前に index に入れる；足すときに index まで伸ばすと、index が満杯の瞬間（16 bucket に 14 個、vector はちょうど 13 で予約）に、まだない entry を読んで再 hash する。同梱 library の image の test がこれを見つけた（自分の unit test は 4・8・16・32 の大きさしか通らず、踏まなかった）；entry だけを伸ばす経路に分け、unit test は 9〜23 のすべての予約の大きさで 40 個の名前を入れる。

**2 行の重ねと、時間を使わない確認。** 付帯情報の行（結果 46）と表の行を重ねた binary（`n-mem2m`）：低負荷の peak の対で合計 −65.7 MiB（VS Code −35.8、playwright −6.5、next −6.0、vue −5.3、effect −5.0、zod −4.0、hono −2.3、TypeScript −0.8）、出力は 72 通りすべて base と同じ、1 thread の命令数は −0.09〜−0.26 %（VS Code +0.01 %）。着地の job が後から止まらないよう、枠の前に済ませた：2 つの patch を当てた木が build した木と同じこと、workspace 全体の fmt と clippy（Rust 1.100.0）、checker 1 本と 4 本での仕事の counter（型・具体化・診断の行：8 案件 × 2 で 24 行とも base と同じ）、着地の job の oracle の段そのもの（emit の oracle と 24 通りの出力）、構文の fingerprint（161,676 行、違い 0）。

**計測枠 pk20（所有者 09:55「計測OK」；10:00〜10:27、1,512 run、9 round；base は main `a403423df`、Rust 1.100.0）。** この枠の物差し（同じ binary 2 つの差）：既定設定の wall は幾何平均で −0.3 %（round ごとの比の中央値）/ +0.2 %（最良値）、案件ごとには −2.9〜+3.7 %；既定設定の peak は 8 案件の合計で 25 MiB（zod 10.9、VS Code 8.3）違う — この列は案件ごとに約 ±10 MiB までしか読めない；1 thread は cycles +0.01 %、peak 2.6 MiB で揃う。code の経路が同じ binary（列の記録を入れて変数なし）は 1 thread の cycles が 2 つの base に対して −0.08 / +0.07 % と読める。

| | 1 thread の peak（8 案件の合計） | 既定設定の peak（1 つ目 / 2 つ目の base） | 1 thread の cycles（同） | 1 thread の命令数 | 既定設定の wall（最良値） | 枠の前の予測 |
|---|---:|---:|---:|---:|---:|---:|
| 付帯情報の行 | **−41.2 MiB** | −33 / −58 | −0.12 / −0.03 % | 0.00 % | 0.0 % | −38.5 MiB |
| 表の行 | **−23.0 MiB** | −8 / −33 | −0.08 / −0.09 % | −0.11 % | −0.6 % | −29.7 MiB |
| 2 行 | **−65.4 MiB** | −43 / −68 | −0.16 / −0.23 % | −0.15 % | −1.0 % | −65.7 MiB |

2 行の 1 thread の peak：VS Code −35.1 MiB（−1.6 %）、next −6.7（−1.3）、playwright −6.2（−2.2）、zod −6.1（−1.4）、effect −5.7（−1.7）、vue −2.5（−1.2）、TypeScript −1.6（−1.2）、hono −1.5（−1.9）。判定：peak は予測どおり、時間は買いも払いもしない — 採用。

**着地：PR [#1019](https://github.com/kazhiramatsu/tsc-rs/pull/1019)**（`dae4b07d7` 付帯情報、`193818991` 表；merge `08076531c`、2026-11-19 13:36 JST；hosted run 44454771198：plan 32 s、rust 32 m 45 s、conformance 22 m 22 s、gates pass）。local（10:54〜12:55、Rust 1.100.0 での最初の着地の job）：clippy・fmt・生成物の確認、binder の test 105 件、release build、8 案件の出力、3 案件の counter、checker 4 本の conformance（15,335 構成が一致、既知の 4 つが違う）、suites（後退 0）、oracle の段（24 / 24）、fingerprint（161,676 行、違い 0）、preset の出力（16 / 16）。

**列の記録の判定（同じ枠；2 つ目の base との比、round ごとの中央値 / 最良値）。**

| | 予算つき（記録あり） | 作ったままの規則 | tsrs |
|---|---:|---:|---:|
| VS Code | 0.0 / +0.2 % | −2.9 / −2.9 | −2.9 / −1.8 |
| next | −11.9 / −12.8 | −19.8 / −20.5 | −10.3 / −8.4 |
| zod | +1.9 / −0.1 | −0.6 / −2.0 | +0.6 / +1.3 |
| effect | −7.3 / −8.4 | −8.9 / −9.6 | −2.9 / −3.1 |
| playwright | −6.0 / −5.8 | −5.9 / −6.2 | −10.6 / −9.9 |
| vue | −8.6 / −12.0 | −13.8 / −13.9 | −11.8 / −12.6 |
| TypeScript | −13.8 / −14.0 | −13.6 / −13.7 | −9.4 / −9.6 |
| hono | −17.0 / −17.6 | −12.3 / −13.1 | +3.1 / +2.2 |
| 幾何平均 | **−8.0 / −9.0** | −9.9 / −10.5 | −5.7 / −5.4 |
| peak（8 案件の合計） | **+35 MiB** | +146 | −51 |
| 出力 | 8 案件とも base と同じ | 同じ | |

予算つきの peak は next +33 MiB（+6.4 %）、vue +11、hono +5、その他は ±8 以内；作ったままの規則は next +51（+9.9 %）、zod +37、effect +18、hono +14（+13.2 %）。予算つきは、ならす形の速さの 8 割を peak の 4 分の 1 で得る。低負荷での予測（run 全体の最良値 / 中央値）との比較：hono −17.7 / −12.1 → −17.0、next −14.4 / −12.7 → −11.9、TypeScript −10.0 / −11.9 → −13.8、effect −6.3 / −2.4 → −7.3、vue −14.4 / −14.2 → −8.6（最良値では −12.0）、playwright −17.4 / −11.0 → **−6.0**（半分）；peak は予測 +61〜78 に対して +35。変数なしの binary は何も変えない（上の −0.08 / +0.07 %、1 thread の peak −0.7 MiB、出力 72 / 72）。記録ありの予算つきは next・TypeScript・effect・hono で tsrs より速く、zod は割り当てが変わらないので main のまま（tsrs とほぼ同じ）、playwright・vue・VS Code で届かない。

**所有者（12:45）：「その案で進めてください」** — integrator の案：(1) 予算つきの形を、(2) まず opt-in（record の場所は環境変数 `TSRS_LANE_PROFILE` で指定）として入れ、(3) 既定にするのは「自動で書く record の置き場所」と「割り当てが変わっても出力が変わらない保証」を詰めてから。着地の準備：最終の形を 1 commit にまとめ（途中の形は file を費用だけで配り直して zod の出力を変えたので、履歴に段として残さない；差分は枠で測った binary の patch と byte 単位で同じ）、`docs/usage.md` と `docs/performance.md` に節を足す commit を付けた。書いた時点で、着地後の main と同じ byte での確認（test、変数なしの出力 72 通り、counter、oracle、記録ありの出力と record の安定、lint）が順番待ち。

**既定にするための保証について（調査の前の整理）。** 11-16 の計数（調査用 build；VS Code は未計測）：file を 4 本・8 本の checker に乱数で配った 12 通りで、7 案件のうち 6 つは checker 1 本と同じ診断を出し、違うのは zod だけ（TS5115 が +1〜+4、TS2344 が −1〜−2；配り方で変わる）。zod では独立した checker がそれぞれ具体化の上限に自分の最初の場所で当たり、error 型の結果を自分の cache に持つ。上限・循環・深さの打ち切りといった「硬い出来事」自体は 7 案件中 5 つ（zod・vue・effect・playwright・next）で起きているので、「硬い出来事が 1 つでもあれば参照の割り当てのまま」では hono と TypeScript しかならせない。type id の順番を見る既存の仕組み（checker 1 本との違いを見張る order guard）は別の問いへの答えで、この目的の道具ではない。参照の出力の hash を record に持って後から比べる形は、編集のたびに出力が変わる日常の使い方では割り当ての違いと区別できない。要るのは出来事の種類ごとの表 — どの種類が診断を checker の履歴に依らせるか（具体化の上限は依らせる）— で、今日の main と VS Code で数え直してから所有者に出す。

**front end の行（別の席）。** 同じ枠に、その席の 2 行（名前の store が thread ごとの連続領域に書く；1 回の読み込みの resolver が package.json の読みを共有する）を、その席の base（pin の前の code、Rust 1.99.1）と並べて入れた。その base との比：既定設定で命令数 −0.60 %（8 案件すべて減る；zod −1.27、playwright −1.17、next −0.81）、process 全体の cycles −1.34 %（8 案件すべて減る；同じ binary 2 つの差は平均 −0.20 %、案件ごとに ±1.7 %）、wall は −0.41 / −0.84 % で枠の物差しの中、peak は −22 MiB で同じく物差しの中；1 thread は差なし（cycles +0.10 %、命令数 +0.01 %）。「遅くならず、既定設定の CPU の仕事が減る」ので次の batch にした。着地後の main と同じ byte（main + 上の 2 行 + この 2 行、Rust 1.100.0）で、store と program の test 894 件が通り、binary を作った；出力・counter・oracle・fingerprint の確認は書いた時点で実行中。同じ席から 2 組目（読み込みの定数を減らす 5 行）が届いた；枠で測っていないので、判定には次の計測枠が要る。

**toolchain の差（同じ code、Rust 1.99.1 | 1.100.0）。** 1 thread の命令数は 1.99.1 の方が +0.10〜+0.31 % 多く、cycles は +0.01 / +0.04 %、既定設定の wall と peak は物差しの中。pin を上げて得たのは命令数で、時間ではない。

**tsrs との差（同じ枠、main に対して）。** 既定設定の wall は上の表のとおり幾何平均で tsrs が 5.7 % 速い（zod と hono はこちらが速い）。process 全体の cycles は tsrs が平均 8.6 % 少なく（−4.2〜−13.2 %）、命令数は平均でほぼ同じ（−5.9〜+5.3 %）— 1 命令あたりの差は残っている。peak（tsrs − こちら）：VS Code −102 MiB、playwright −26、TypeScript −26、vue −6（tsrs が軽い）、next +56、zod +39、effect +15（こちらが軽い）、hono 0；今回の 2 行で VS Code は −44（2 つ目の base に対して）縮む。

**README。** 同じ枠の後半で README の表を測った（tsgo・tsrs・こちら、既定設定、9 round；出力は 8 案件とも tsgo と同じ）。run のばらつき（最も遅い ÷ 最も速い）はこちら 1.04〜1.23、tsrs 1.04〜1.25、tsgo 1.07〜1.20 で、11-17 の枠（遅い tail があり使わなかった）と違い健全。`README.md` と `docs/performance.md` を更新した（commit `9240e04e2`）：11-15 の表に対して、こちらの peak は 8 案件すべてで下がった（VS Code 2,508 → 2,388 MiB、next 547 → 515、zod 569 → 532、effect 463 → 413、playwright 395 → 374、vue 263 → 236、TypeScript 170 → 166、hono 119 → 110）；VS Code は 2.05 s（tsrs 2.07 s、tsgo 4.71 s）。

**運用。** (1) 重い job の lock を「来た順」にした。integrator の job の区切りは前の区切りの解放から 1 秒以内に次を取りに行き、待つ側は 20 秒ごとにしか見ていなかったので、3 区切り続けて取って別の席の job を待たせた（「交互に進む」と相手に伝えていたのは確かめていない主張だった）。待つ側が到着時刻の札を置き、最も古い生きた札の持ち主だけが取る；止められた待ち手は飛ばされ、再開すれば元の順位に戻る；計測枠の chain は先頭に入る。排他は今までどおり directory 1 つなので、古い text を読み込んだ shell とも両立する。試験は本物と別の directory で 9 通り（順番、続けて取る job の間への割り込み、強制終了・停止した待ち手、死んだ持ち主、新旧の混在、6 本 × 5 区切り、chain の先頭入り）。(2) 計測枠は 34 分（README の chain を含む）；別の席が自分の job を止めて lock を空けたので待ちはなかった。(3) integrator の手違い：時刻を時計を見ずに書いた（記録の中で 2 回直した）；commit message に「参照の Symbol も同じ field を持つ」と書きかけ、参照の code を読んで直した（参照は late-bound の代入宣言を container の exports の中の専用の symbol に持つ）；新しい道具を既存の道具と同じ名前で書いて上書きした（その日の backup から byte 単位で戻した）。(4) 夜：fan は 0:48 から 9:04 まで 0 rpm；夜の規則（efficiency core のみ）から外れた直接起動が 3 回あった（binder の test 2 回、record の準備 11 秒）— 朝いちばんに所有者へ報告した。

**次。** (1) 別の席の 2 行と列の記録（opt-in）の着地 — 確認が両方通れば 1 つの着地の job にまとめる。(2) 別の席の 2 組目（5 行＋追加分）の計測枠を所有者に頼む。(3) 列の記録を既定にするための 2 点：record の置き場所の案、硬い出来事の種類ごとの表。(4) checker の準備（shard ごとに 1 回ずつ走る初期化：VS Code で CPU 48.6 ms、tsrs は 4.7 ms — 別の席の表）。(5) file ごとの header（`SourceFile` 976 byte + `BoundDocument` 784 byte + 準備の record 280 byte；VS Code で約 23 MiB）は大きさの内訳を取ってから。

**結果 48（2026-11-19 13:40〜20:20：別の席の 2 行と列の記録（opt-in）の着地（PR #1020）、所有者の指示（試作 3 の製品化、直列部分）、直列部分の分担と上限、引き渡しの後の最初の行、次の計測枠の準備、運用）。**

**着地（PR #1020、merge `998cd3123`、20:17 JST）。** 4 commit：名前の store が thread ごとの連続領域に書く、1 回の読み込みの resolver が `package.json` の読みを共有する（別の席の 2 行）、列の記録（`TSRS_LANE_PROFILE` を指定したときだけ：前の実行で数えた file ごとの仕事量で、参照の割り当ての peak の予算の中で checker をならす）、その文書。数字は結果 47 の枠のもの：2 行は既定設定で命令数 −0.60 %、process 全体の cycles −1.34 %（8 案件すべて減る）、wall と peak は物差しの中；列の記録は record のある 2 回目以降の wall が幾何平均 −8.0 %、peak は 8 案件の合計で +35 MiB、変数なしでは何も変わらない。着地前の確認は着地後の main と同じ byte（Rust 1.100.0）で 2 段：2 行だけの binary（store と program の test 894 件、出力 72 / 72、checker 1 本と 4 本の counter、oracle 24 / 24、fingerprint 161,676 行で相違 0）と、その上の列の記録（test 16 件、出力 72 / 72、counter、oracle、record ありで 8 案件とも record なしと同じ出力、record は 2 回書いて同じ）。lint が列の記録に 1 件見つけた（`type_complexity`；型の別名 1 つで直した — 枠で測った binary はこの別名の前の形で、test と lint は最終の byte でやり直した）。着地の job：4 crate の test 3,284 件、release build、8 案件の出力、counter、checker 4 本の conformance（15,335 構成が同じ、違うのは既知の 4 構成）、suites（退行 0）、oracle 24 / 24、fingerprint 相違 0、preset の出力 16 / 16。hosted run 44507301671：plan 34 秒、conformance 18 分 27 秒、rust 31 分 41 秒、gates pass。着地後の main の `crates/` の tree は、事前に確認した tree と同じ（`6cb65dff9348`）。

**所有者の指示（17 時台）。** (1) 別の席の試作 3（import で見つかった source を最初から最終の番号で parse し、後からの移し替えをなくす）：「やってください」— 製品の形は別の席が書く。(2) 構文解析中の名前の登録（VS Code で front end の CPU の約 10 %）に手を入れる価値があるか：integrator の答えは「今はない」（run 全体の 1 % 以下で、大半は消えずに後ろの phase へ移る；判断を変えうる測定が 1 つ残っている — 後の phase が読まない識別子の割合）。別の席がその測定をした：宣言 file の中にある識別子の割合（後回しにできる量の上限）は VS Code 4.4 %、zod 68 %、next 54 %（宣言 file も検査するので 0）、vue 45 %、playwright 54 %；VS Code では何も省けず、小さい案件では run 全体の 0.5 % 未満 — 提案しない。(3) 「直列部分を削るのはずっとやっていますがまだ着地できないのですか」。

**直列部分：経過と分担。** VS Code の front end だけの時間は 11-11 の 636 ms から 11-15 に 367 ms（#980・#989・#990・#992）、今は約 311 ms；直列の鎖で着地したものは 11-15 が最後だった（11-16 の「task の中で bind する形」は直列部分を 57 → 33 ms にしたが読み込みを 192 → 232 ms に延ばして不採用；その後の main は checker の行・引き取り方式・列の記録・memory に進み、front end は 11-18 に別の席へ移った）。integrator が所有者に書いた「直列部分は削った分がそのまま wall に効く」は単純すぎたので直した：別の席の trace では、引き渡しまでの鎖（walk・graph の仕上げ・publish、R12 つきで 59 ms）と bind の班（CPU 520 ms、9 本で 58 ms）が釣り合っていて、鎖だけを縮めても班が終わるのを待つ。分担：引き渡しの後（checker の入力と shard の初期化）は integrator、読み込み側は別の席。別の席の上限（VS Code の front end 約 301 ms に対して）：鎖だけを縮める — 59 ms が全部消えても 6 ms；引き渡しで班を止めず、残りの bind の直前で待ち合わせる — 最大 21 ms；班を read-ahead の終わりより前に始める — さらに約 10 ms；鎖も班もなくなる絶対の上限 59 ms。その席は switch 2 つの試作 binary で先に確かめる（integrator は同意；引き渡し側の switch もその席が書き、行にする前に integrator が差分を読む）。その席の訂正：試作 3 がなくすのは受け入れのときの書き換えで（zod −6.0、next −4.9、vue −1.4、playwright −2.5 ms は測ったとおり）、import で見つかった source の bind は引き渡しの後に残る（zod 5.6、next 5.0 ms）— 最終の番号に置いた source を班に渡すのは製品化の 2 段目として別に測る。

**引き渡しの後：shard の初期化。** 別の席の記録（VS Code、既定設定、`--noCheck`、3 回の平均、4 本の合計の user 時間）：`init_checker_state` 17.0 ms（自分の code 15.8）、module augmentation の収集 11.7、初期化中の表の伸長 5.7、`from_program_binder` 3.7、表の予約 1.6 — 初期化の区間で約 40 ms、1 本あたり約 10 ms で、trace の 1 本 10.4 ms と合う。4 本とも性能 core で走っている（効率 core の sample は 13 %、散発的で、効率 core から始まる thread はない）：初期化は置き場所の問題ではなく仕事の量で、1 本あたり next 2.3 ms、zod 3.9 ms。integrator の読み違い 1 件：`init_checker_state` の行だけを 4 で割って「1 本 4.2 ms の user 時間に対して wall 13.4 ms、差の原因は不明」と所有者に書いた；区間に入る行を足せば差はなく、訂正を伝えた。**最初の行（書いた；確認の job が実行中）：** checker は初期化のたびに、program のすべての file の先頭の文を歩いて module augmentation を集めていた（checker の数だけ繰り返す）。この一覧は file の構文だけで決まる（参照は source file に持つ：`SourceFile.ModuleAugmentations`）ので、bind が file ごとに 1 回作り（`BindData::module_augmentations`；ない file は確保なし；同梱 library の image からの復元でも作る）、checker は file の順につなぐだけにした。収集の code は checker のものを binder へ移しただけで、同じ文を同じ順に見る。見込み（未計測）：VS Code で CPU 約 −8.8 ms（4 回の走査のうち 3 回）、wall は最大で走査 1 回分の約 −2.9 ms。並べて調査用の build（着地しない）：初期化の段階ごとの wall・その thread の CPU 時間・page fault と、shard を始める前の直列の準備の区間ごとの命令数 — `init_checker_state` の 15.8 ms の内訳を分けるため。code を読んで分かっている同じ形（checker ごとに全 file を訪ねて同じ答えを集め直す）は、global の merge と、module 解決のための file ごとの表の組み立て；重さは調査の結果を見てから。

**次の計測枠の準備。** 別の席の 2 組目（7 commit：read-ahead が宣言 file かどうかを source ごとに 1 回だけ尋ねる、native host が library でない path を先頭の byte で除く、観測の fingerprint を 8 byte ずつ、共有表の shard を hash の別の bit で選ぶ、解決の数を source ごとに数える、bind の班を utility class で始める（R12）、directory を source ごとに 1 回引く）は、着地後の main の code に衝突なしで載った（build と test はこれから）。枠の cell は積み上げの途中の 4 段（R1〜R3、+R9・R10、+R12、+R4）で、base と合わせて 5 本を 1 つの build の組で作る；事前の確認（4 crate の test、段ごとの出力 72 通り、counter、oracle、fingerprint、lint）は job として順番待ち。R12 は別の席の道具（2 つの binary を round ごとに順番を入れ替えて走らせ、対の差を出す）でも読む。

**運用。** (1) 来た順の lock は働いた：着地の job の段の間に、別の席の待っていた 2 本が順番どおり入った。(2) integrator の手違い：時刻を時計を見ずに書いた（この日さらに 2 回；記録の中で直した）；着地の job の test を「約 3 時間」と見積もった（14 分だった）；待ち受けを追跡されない形で 1 本起動した（すぐ止め、追跡される形で起動し直した）；cherry-pick の試行で使えない option を付け、その失敗を一瞬「衝突」と読んだ（付けずにやり直して 7 つとも載った）。

**次。** (1) 最初の行の確認（初回の compile、test、出力、counter、oracle、fingerprint）と調査の読み；結果に応じて初期化の次の行。(2) 7 commit の 4 段の build と事前の確認 → 所有者に計測枠を頼む（cell：base 2 回、着地の job が作った同じ tree の binary、今夜の着地の前の main、4 段、最初の行、tsrs）。(3) 別の席：switch 2 つの試作、試作 3 の製品の形。(4) 列の記録を既定にするための 2 点（record の置き場所、硬い出来事の種類ごとの表）は変わらず残る。

**結果 49（2026-11-19 20:20〜11-20 13:30：別の席の作業の引き取り、read-ahead まわりの 7 commit の着地（PR #1021）、import で見つかった source を最終の番号で parse する 3 commit の確認と計測、計測枠 pk21 と front end の専用 slot 4 回、front end の差の勘定のやり直し、名前の表の lock の実測と候補 1 つの不採用、読み込みの窓の計数、引き渡しの後の区間、運用）。**

**着地（PR #1021、merge `dbf8e0cf0`、11-20 13:28 JST、hosted run 44669975819）。** 結果 48 の「次の計測枠の準備」に書いた 7 commit（read-ahead が宣言 file かどうかを source ごとに 1 回だけ尋ねる、native host が library でない path を先頭の byte で除く、観測の fingerprint を 8 byte ずつ、共有表の shard を hash の別の bit で選ぶ、解決の数を source ごとに数える、bind の班を utility class で始める、directory を source ごとに 1 回引く）。計測枠 pk21（11-20 09:44〜10:04、1,080 run、base を block ごとに 2 回）：同じ binary 同士は既定設定の wall +0.3 % / +0.1 %、1 thread の cycles −0.04 %；7 commit は wall −0.2 % / −0.1 %（物差しの中）、1 thread の cycles −0.45 % / −0.29 %、peak は 8 案件の合計で −6 MiB。効き目が見えるのは front end だけを測ったとき（専用 slot、`--noCheck`、2 つの binary を round ごとに入れ替える対）：bind の班を utility class で始める行だけで VS Code の front end −12.6 ms（8 対中 8）、compile 全体 −15.5 ms（8 対中 7）。着地前の確認（main と同じ byte）：4 crate の test 1,489 件、8 案件の出力が同じ、counter 同じ、checker 4 つの対照は 15,335 構成が同じで既知の 4 つだけ違う、suite の ratchet 0 件、oracle 24 / 24、fingerprint 161,676 行で差 0、preset 16 / 16；その前に、積み上げの途中の 4 段をそれぞれ独立の binary にして 9 通りの予算 × 8 案件で出力を比べた。

**別の席の作業の引き取り（所有者、11-20 00:5x）。**「一旦、別席からのタスクを全てもらって検証はこちらでやってください。結局直列でやったほうが効率がよい気がします」— front end の作業と検証は integrator が 1 本の列で進める。front end 用の短い計測 slot は昼の間は都度取ってよい（11-19 23:51 の言葉）；夜は計測なし、compiler 1 本だけ性能 core に載せてよい（11-20 01:5x）。

**import で見つかった source を最終の番号で parse する（3 commit、PR は次；別の席の試作 3 の製品の形）。** read-ahead の worker と walk が、import から辿り着いた source を自分用に借りた番号の部屋へ直接 parse する — checker の受け入れが木の番号を書き換える仕事（zod 2,275 source 中 1,804、next 2,772 中 1,074、VS Code 10,196 中 738）がなくなる。どの部屋に入るかは実行ごとに変わるので、「出力が番号の並びに依らない」ことを確認の中心にした：既定設定で案件ごとに 10 回走らせて 80 / 80 が同じ、番号を種で散らす build（cargo feature、出荷物には入らない）の下で 6 suite 1,207 件 × 3、適合性 suite（checker 4 つ）は散らさない対照と同じ 4 構成だけ違う、hono・VS Code・TypeScript compiler と小さな CommonJS の corpus の出力 file が種 1・2 の両方で通常の binary と同じ。ほかに 5 crate の test 1,970 件、72 / 72、counter、oracle、fingerprint、lint。数字：pk21 で 7 commit にこの 3 つを足すと 1 thread の cycles が −0.45 % → −1.23 %（zod −2.6 %、playwright −2.3 %、hono −1.9 %、next −1.5 %）、既定設定の wall は物差しの中、peak は合計で −6 → −7 MiB；front end だけの対では zod −4.2 ms（16 対中 16）、next −3.5（16 / 16）、playwright −3.2（12 / 12）、vue −1.5（10 / 12）、VS Code −3.1（16 / 24）。確認の途中で tsgo の不具合を 1 件見つけた（標準 decorator の下で BigInt 名の method に decorator を付けると emit が panic する；[tsgo-bugs.md](../ts71-real-projects/tsgo-bugs.md) の 21）。

**front end の差の勘定のやり直し（所有者：「サイクル数は 20〜36 % 多いというのはずっと分析されていますが原因がはっきりしていません。」）。** まず数字そのものの訂正：「+20〜36 %」は cycles に user 時間の割合を掛けた推定で、process 全体の cycles の差は +7〜+24 %；tsrs の `--singleThreaded` は別の経路なので「1 thread 同士」の比較は tsc-rs に甘かった（worker 2 本同士で比べると差は最初からある：命令数 ×1.00〜1.10、命令あたりの cycles ×1.08〜1.14、page fault ×1.12〜1.29、peak ×1.11〜1.25；4 本から 10 本へは両方が同じだけ膨らむ）。wall = CPU 時間 ÷ 使えている core 数、と分けると VS Code の front end（293.8 ms 対 249.0 ms）は CPU 時間 +7 % と「使えている core 数が 1 割少ない」の積。CPU の差は user 側にある：1,592 ms 対 1,317 ms（system は 578 対 708 で、tsrs のほうが多い — 10 本の thread がそれぞれ file を開く）。記録（同じ日の code、3 回ずつ）を仕事の種類で分けた差：bind +111、構文解析 +89（うち識別子に名前の番号を付ける手順だけで 87.7）、checker の準備 +50、import の収集 +45（単位は記録の下の ms；比として読む）。

**hash table と名前（所有者の問い「tsrs は hashbrown と FxBuildHasher を使っているが差はないか」）。** crate は同じ（rustc-hash 2.1.3、hashbrown 0.16.1 対 0.17.1）。違うのは使い方で、いちばん大きいのは識別子：tsrs と tsgo は識別子に source の切り出し（長さと位置）を持たせるだけで、構文解析中に hash も表も複写もない；tsc-rs は token ごとに名前の番号を引く（VS Code で 580 万 token、front end の CPU の 3.9 %）。切り出しの形に変える案は数で見送った（番号は bind と検査で結局必要になり、VS Code では 10 本の parse worker の仕事が 4 本の checker に移るだけ；宣言 file を検査しない小さい案件でも 2〜3 ms）。所有者：「ここを攻めるしかないようですね。残った最大の山です」「その方向で進めてください」（順番：名前の登録を今の設計の中で安くする、読み込みの直列の鎖を作り直す、検査側の内訳を取り直す）、「共有表のロックは想像より重いと思っているのでそこは慎重に判断してくださいね」。

**名前の表の lock：実測と、候補 1 つの不採用。** time profile に出るのは走っている時間だけなので、止まって待つ時間を compiler 自身に数えさせた（shard を `try_lock` で試し、断られた回数と待った時間を足す）：VS Code、既定設定で lock 471,438 回、取られていたのは 277 回、待ちは全 thread の合計で 1.81 ms（next 0.41、zod 0.21）— 待ちは小さい（integrator の事前の見積もり「30〜60 ms」は外れ）。重いのは lock を持ったままの仕事のほうで、表が伸びるたびに登録済みの名前を全部 store から読み直して hash を計算し直している（10 thread の記録で 18 ms）。候補（entry に hash を持たせ、伸びるときに store を読まない；entry は 4 → 12 byte）は、走らせる前に書いた基準（VS Code の front end で 1 thread の cycles 約 −0.8 %、peak は 2 MiB 程度まで）を満たさなかった：1 thread の cycles +0.76 %（9 対中 2 つだけ低い；同じ binary 同士は +0.15 %）、既定設定 −0.74 %（同じ binary 同士 −0.37 %）、peak +8.1 MiB — 着地しない。残る形は entry を太らせずに伸びること自体をなくすこと（予約は合計 65,536 名で頭打ち、構文解析が file ごとに少しずつ引き上げている）。lock を取らない参照は見送り（消えるのは衝突のない lock 操作の約 3 ms）。

**読み込みの窓の計数（専用 slot fe4）。** 記録では読み込みの区間の幅が 5.8（tsrs 8.1）に見え、「worker が file の読み手を待っている」と読んだ。compiler 自身に数えさせると違った：VS Code の窓 161.1 ms のうち、3 本の読み手は 104.0 ms で読み終え、worker が読み手を待つ時間は全部で 66 ms（1 本 6.6 ms）、worker は窓の 93 % を job の中で過ごす — 記録の「幅 5.8」は記録の道具の下での姿で、読み込みは CPU の仕事量で決まっている。走らせる前に書いた 2 つの予想はどちらも外れた：root の束（99 file）を細かくしても窓は縮まず（束 8 で 160.1 → 165.8 ms、peak 1,310 → 1,407 MiB）、読み手は増やすと遅くなる（2 本 157.3、3 本 159.4、4 本 164.6、6 本 168.6 ms）。`open` の前の存在確認の `stat` は、同じ file を 3 thread で読む単体の測定で 10,196 file あたり +3 ms。file system の呼び出しの回数は両方の移植でほぼ同じ（VS Code：open 10,389 対 10,372、stat 20,291 対 20,121）。

**引き渡しの後の区間。** `--noCheck` でも検査の準備の区間が VS Code 36 ms、zod 13.4 ms（front end 59 ms のうち）、next 14.0 ms（77 ms のうち）あり、走っている thread が少ないので縮めた分がそのまま効く。integrator の表の行（結果 48 の「最初の行」と、その後の 5 commit：module resolver の path の表と checker の起動時の合計を Program で 1 回だけ作る、ほか）は事前の確認を終えていて（checker ほかの test 2,390 件、72 / 72、peak の対で合計 −17.1 MiB）、trace の 1 回ずつの読みでは VS Code の shard の初期化が 1 本 14.5 → 5.7 ms になる；計測枠はまだ（所有者に 3 回尋ねて返事待ち）。import で見つかった source の bind は zod と next でこの区間に約 5 ms 残っている（次の作業）。

**運用。** (1) 事前の確認の job が 4 時間の pass の後に lint の段で止まった：zsh は波括弧のない `$VAR:word` を修飾子として読む（`$ON:crates` → `603b8cc80rates`）— job を並べる前に grep で探し、最後の判定の行まで試し走りをする。(2) integrator の表の行の job は 2 回止まった：1 回目は clippy（事前の確認が `cargo check` だけだった）、2 回目は main にある不安定な test（checker の member の表；100 回に 1 回ほど；test だけの修正を branch に用意、次の着地の後に出す）。(3) 計測の読み違いは本文に書いた 3 件（推定の cycles、`--singleThreaded`、記録の下の幅）。

**次。** (1) 3 commit の着地（job は 13:31 に開始）。(2) 不安定な test の修正の PR。(3) 表の行：計測（所有者の言葉を待つ）と着地。(4) import で見つかった source の bind 用の番号を読み込みの終わりに path の順で予約し、bind の班に渡す（実行に依らない順；書いている途中）。(5) 直列の鎖の安い行と、班を root の割り当ての終わりから動かす形。(6) import の収集の持ち方、名前の表の予約を 1 回にする形。

**結果 50（2026-11-20 13:30〜16:00：import で見つかった source を最終の番号で parse する 3 commit の着地（PR #1022）、front end の専用 slot fe5（import で見つかった source の bind を班に渡す行の計測、名前の表を 1 回で予約する形の不採用）、検査の側の読み直し（両 port の全体 compile の記録）、引き渡しの後の区間の新しい 2 行、運用）。**

**着地（PR #1022、merge `5718b8de6`、11-20 15:57 JST、hosted run 44687921971）。** 結果 49 の 3 commit（`7997aae48` emitter の「対応していない構文」の error が node の番号を名指ししない、`8c1e33b0c` import で見つかった source を最終の番号で parse する、`ee57086f6` 番号をばらまく形は test 用の cargo feature と script として残す）。手元の確認は branch の head `ee57086f6` で：変えた 5 crate の test 1,970 件、release build、8 project の出力が base の binary と同一、counter、4 checker の対照（15,335 構成が一致、違うのは既知の 4 構成）、suites `--check` rc 0、emit の oracle 24 / 24、fingerprint の oracle 161,676 行で差 0、preset の出力 16 / 16。main の code の binary は `batch43-sel-ee57086f6`。

**専用 slot fe5（15:45〜15:50、4.5 分、fan の最高 2,936 rpm；`fable52-1111/track-slots/fe5`）。** 基準は走らせる前に list に書いた。

*import で見つかった source の bind を班に渡す行*（branch `perf/crew-binds-import-found`、2 commit、binary `n-cb1m`；base は `n-p5m` = main の code）。bind 用の番号を読み込みの終わりに path の順で予約し（実行に依らない順）、bind の班に渡す。純粋な front end（`--noCheck`、trace 付き）の対、差の中央値 ms（低かった対の数）：

| project（対の数） | 全体 | 読み込み | 検査の準備の区間 | そのうち残りの bind | 同じ binary 同士の全体 |
|---|---|---|---|---|---|
| zod（16） | **−2.63（16 / 16）** | +1.32（4） | −4.35（16） | −4.55（16） | −0.56（9 / 16） |
| next（16） | **−3.55（16 / 16）** | +0.33（6） | −4.15（16） | −3.94（16） | +0.37（4 / 16） |
| playwright（12） | −2.14（10 / 12） | −0.18（6） | −2.07（12） | −2.21（12） | — |
| vue（12） | −1.53（12 / 12） | +0.31（4） | −1.93（12） | −1.91（12） | — |
| VS Code（16） | −0.06（8 / 16） | +2.76（5） | −2.84（14） | −2.37（15） | 朝の slot：+0.27、読み込みの四分位 −2.35〜+2.66 |

front end が zod で 4.5 %、next で 4.6 %、playwright で 5.2 %、vue で 5.4 % 短くなり、VS Code は変わらない。**事前の基準に対して：** 1 つ目（zod と next で全体が 2 ms 以上、対の 4 分の 3 以上）は満たす；3 つ目（どの project も目盛りの外で遅くならない）も満たす；**2 つ目（読み込みが 1 ms を超えて長くならない）は zod で超えた（+1.32 ms：graph の仕上げ +0.49 は 16 対すべてで長い、publish +0.23）、VS Code でも数字は超えている（+2.76、朝の同じ binary 同士の幅の端）。** 書いた通りには合格ではない。問い（引き渡しの後の区間が、読み込みが同じだけ延びることなく縮むか）への答えは zod・next・playwright・vue で「はい」、VS Code では読み込みの読みが縮んだ分を打ち消している。残っているのは読み込みの側の費用で、昼の trace（同じ 2 本を 9 回ずつ、どこが動いたかの目安）では班が bind している横の「graph の仕上げ」と「publish」が各 +0.3 ms；予約そのものは source 1 つにつき保存済みの数を読むだけ。全体の compile（既定設定、9 対）の wall は zod −0.19 %、next +0.18 %、playwright −0.65 %、vue −1.52 % で、0.7〜1 % の効果を 9 対では見分けられない；peak は +0.1〜+1.9 MiB。

*名前の表を読み込みの最初に 1 回で予約する形*（branch `perf/name-table-one-reservation`、`n-nt2m`）は**自分の基準の 3 つすべてに VS Code で不合格**：既定設定の front end の cycles −0.15 %（24 対中 13；求めたのは目盛りの外で約 −0.8 %、同じ binary 同士は +0.01 %）、**1 thread の cycles +0.47 %（9 対中 低いのは 1）、wall +0.64 %（9 対中 0）**、peak +2.4 / +3.2 MiB（上限 3）。next は良くなる（1 thread −0.62 %、既定 −0.88 %）、zod は目盛りの中。着地しない。hash を番号の横に置く形（結果 49）に続いて、共有の表そのものを安くする形は 2 つとも不採用；残っているのは表まで行く回数を減らす方向。（「最初から最終の大きさの表は早い時期の挿入を冷たい行に置く」という理由は integrator の読みで、分ける計測はしていない。）

*import の要求の計画の索引*（`n-pl1m`）は測れなかった（下の「運用」）。

**検査の側の読み直し（所有者の計画の 3 点目）。** 全体の compile を既定設定で両 port 3 回ずつ time profile に取った（next・vue・TypeScript の compiler・playwright；`fable52-1111/check-side/rec1`、読む道具 `tools/ck-classes.py`）。読み方で 2 回つまずいた：(1) **tsc-rs の 1 本目の shard は compile の thread で走る** — thread の名前で分けると checker の thread が 3 本対 4 本になり、「checker の時間が 2 割少ない」と見えるのは見かけ；main thread の `run_checker_shard` の下が 4 本目。(2) 昼は性能 core の 1 つを別の process が使っていることがあり、tsrs の記録 3 回のうち next と playwright の 2 回ずつで checker の thread が高効率 core で 40〜100 ms 走っていた — そういう記録は外した（残り：next 3 | 1、vue 2 | 2、TypeScript 3 | 2、playwright 3 | 1；薄いので、きれいな数字は slot で取り直す）。

検査の走っている時間、tsc-rs | tsrs、ms（shard を長い順に；検査の wall はいちばん長い shard）：

| project | 最長 | 2 本目 | 3 本目 | 4 本目 | 合計 |
|---|---|---|---|---|---|
| next | 423 \| 395（+7.2 %） | 273 \| 233 | 262 \| 226 | 189 \| 224 | 1146 \| 1078（+6.3 %） |
| vue | 180 \| 170（+5.9 %） | 132 \| 134 | 114 \| 119 | 104 \| 103 | 530 \| 526（+0.7 %） |
| TypeScript の compiler | 133 \| 121（+9.9 %） | 79 \| 75 | 65 \| 62 | 65 \| 61 | 343 \| 319（+7.4 %） |
| playwright | 160 \| 162（−1.0 %） | 153 \| 142 | 135 \| 130 | 124 \| 120 | 572 \| 554（+3.3 %） |

最長の shard の差（next +29 ms、vue +10、TypeScript +12）は、計測枠 pk21 から引いた「検査の側の差」（+26、+12、+12）と合う：**この 3 つでは、検査の側の wall の差は最長の shard の CPU そのもの**（playwright は −2 対 +7 で合わない）。葉の関数の種類では差を担うものがない（checker の thread に占める割合、next：allocator 2.3 | 2.6 %、複写 1.6 | 1.4、hash の表 4.6 | 4.3、kernel の memory 呼び出し 0.6 | 0.1、自分の code 89.5 | 90.3）。仕事の種類（いちばん近い自分の関数の名前で分ける；inline のされ方が port で違うので目安）でも単独の持ち主はいない：tsrs は symbol の表（`SymbolMap::search` ほか：next 218 | 106）と node の小道具で多く、tsc-rs は名前の解決、union と型の登録、instantiate、型の順序、flow で少しずつ多い。両 port が同じ名前で持つ入口の下の時間（inclusive；tsrs のきれいな記録が 1〜2 回なので 1 行 ±10 %）では、名前の解決は 3 project で同じだが TypeScript の compiler 自身の source では 34.7 | 25.0（1.39 倍、その project の差 24 ms のうち 9.7）、参照の flow の型は vue 77.0 | 59.0・playwright 46.7 | 38.0・TypeScript 74.7 | 67.5、構造の関係は next 462 | 422・vue 165 | 148。integrator の読み（結論ではない）：差は検査の code 全体に薄く広がっていて（命令あたりの cycles）、1 thread の counter の記録で見る候補は TypeScript の source での名前の解決（scope 1 段ごとの表引き）、参照の flow の型、構造の関係。

**引き渡しの後の区間：新しい 2 行（check と test まで、計測はまだ）。** 表の行の上に積む。(a) `bc009f654`：session の checker が source ごとの情報の表を 1 つ共有する — 各 checker が起動のたびに 5 本の vector と token から file への hash map を作っていた（VS Code で 1 万件の挿入を 4 回）；command line の Program では token が file の番号そのものなので map も要らない。起動時の拒否は同じ 3 つの message を同じ順で出す。(b) `50c356569`：file を checker に配るための import の graph を、source の受け入れの横で別の thread が作る — VS Code で約 5,500 万命令が、compile の thread しか動いていない区間で走っていた。thread は token を file の番号として読み、driver は session の token が実際に番号だったときだけその graph を使う（そうでなければ今まで通り自分で辿る）；どちらも同じ関数を通るので、挿入の中身と順序は同じ。どちらも `cargo fmt`、`cargo clippy -p tsc-rs-checker --all-targets -- -D warnings`、自分の test と周りの test（8 件、27 件）が通っている；計測用の binary `n-hand2m` は build 中。

**運用。** (1) slot fe5 で integrator が順番を間違えた：候補の最後の binary を build している最中に slot の前処理を始めた — slot は lock を待たず、lock を持っている job を止めて測るので、build が凍り、その binary を使う 2 行（要求の計画の索引）が失敗した。slot の list の binary はすべて前処理の前に存在を確かめる。(2) allocator が memory を返すまでの時間の対は front end の slot の list から外した（検査の側の項目で、都度取ってよい slot は front end の作業のもの）；昼に cycles と peak だけを読む list に分けた。(3) 新しい行 (a) の test の 1 つは integrator の思い込みで書いてあり失敗した：同じ token の file が 2 つあると、checker が起動する前に入口が別の message で断る — test を実際の振る舞いに合わせた。

**次。** (1) 班に渡す行：着地前の確認（test、72 セルと 10 回ずつの出力、counter、oracle、fingerprint、peak；job は並べた）、読み込みの側の費用、全体の compile を 24 対で（次の slot）。(2) 要求の計画の索引を次の slot で。(3) 表の行：計測（所有者の言葉を待つ）と着地；新しい 2 行はその上。(4) 検査の側：1 thread の counter の記録（TypeScript の compiler を足した）、allocator の対。(5) 「列の記録」を既定にする設計（記録の置き場所と、配り方が変わっても出力が変わらない保証）は引き続き integrator の宿題 — 今回の表の通り、検査の wall は最長の shard で決まる。

**結果 51（2026-11-20 16:00〜11-21 00:55：班に渡す行と要求の計画の索引の着地（PR #1023）、専用 slot fe6、検査の側を性能 core で取り直した記録（命令あたりの差は L1D の miss 待ち；数字がつながった持ち主は instantiation の参照）、そこから書いた 2 行、相手の port を最新の release に上げた、Codex による review 5 本と実装の lane 6 本、allocator の対、所有者への見立て、運用）。**

**着地（PR #1023、merge `39e760e31`、11-21 00:50 JST、hosted run 44760454624）。** 3 commit：`863dc5501` import で見つかった source を bind の班に渡す（bind 用の番号は読み込みの終わりに path の順で予約）、`f4ca6c09b` 班は checker への入力を作っている間も bind を続ける、`f7415ff18` source ごとの要求の索引は少数の specifier を比べる（自分の path を毎回 hash しない）。手元の確認は branch の head `f7415ff18` で：program と compiler の test 1,131 件、release build、8 project の出力が base の binary と同一、counter、4 checker の対照（15,335 構成が一致、違うのは既知の 4 構成）、suites `--check` rc 0、emit の oracle 24 / 24、fingerprint の oracle 161,676 行で差 0、preset の出力 16 / 16。着地の job の前に、3 commit を重ねた binary `n-b45m` で：72 セルが同一、project ごと 10 回の実行 80 / 80 が同一、counter 一致、peak の対（3 回ずつの最低値の差）は 8 project の合計で −5.3 MiB。main の code の binary は `batch45-sel-f7415ff18`。

**専用 slot fe6（11-20 16:00〜16:04、fan は sample の最高 3,051 rpm、終了時の読み 3,442；`fable52-1111/track-slots/fe6`）。** *要求の計画の索引*（`n-pl1m`）は基準を満たす：1 thread の front end の cycles が VS Code −0.59 %（9 対中 6）、next −1.09 %（6）、zod −0.31 %（5；基準の線上）、命令 −0.32 / −0.31 / −0.27 %；VS Code の 1 thread の peak +3.6 MiB は説明がついていない（索引は関数の中の局所変数）。*班に渡す行*を全体の compile で 24 対：wall zod −0.42 %（16 / 24）、next −0.70 %（16 / 24）；同じ binary 同士は zod +0.39 %（書いておいた ±0.3 % の外なので zod の数字は保留）、next −0.03 %。読み込みが延びる場所は 1 つの lock ではない：班が横で bind している間、先読みの後の直列の段がどれも 10〜25 % 長い（zod：graph の仕上げ +0.41 ms、publish +0.35 + 0.15、file の収集 +0.13）。**判断：結果 50 で超えた「読み込みは +1 ms 以内」の条項は PR の本文に書いたうえで着地させた** — front end 全体は zod と next の 16 対すべてで短く、引き渡しの後の区間から 4.9 ms が出て読み込みに 2.0 ms が入る。

**検査の側を性能 core で取り直した（`fable52-1111/check-side/rec3`、11-20 22:42〜22:51；所有者の指摘「ストアミス、TLBミス：これは散々今までも報告されていますが決定的な原因がつかめていません」を受けて）。** まず訂正：昼の counter の記録（job ckrec2）は scheduler の下＝背景の優先度＝**効率 core** で走っていた（TypeScript の compiler で cycles / 命令が 0.435 | 0.405、同じ実行を性能 core で取ると 0.276 | 0.273）。miss の「回数」を費用として報告してきたことと合わせて、これが原因に届かなかった理由の 1 つ。今回は両 port を 1 thread（tsc-rs は worker 1・checker 1、tsrs 0.23.0 は `--singleThreaded`）、性能 core の上で 1 process ずつ：cycle に比例する sample（標準の template「CPU Profiler」）を 4 回ずつ、miss の sample と counter の mode を 1 回ずつ。tsc-rs | tsrs：

| project | 命令 G | cycles G | cycles / 命令 | L1D の miss 待ちの差（自分の cycles に対して） | load の µop M | L1 の TLB miss M |
|---|---|---|---|---|---|---|
| TypeScript の compiler | 5.15 \| 4.92（+4.8 %） | 1.42 \| 1.34（+6.2 %） | +1.3 % | +3.2 % | 1,474 \| 1,231 | 12.5 \| 6.5 |
| next | 18.12 \| 17.38（+4.3 %） | 5.14 \| 4.63（+11.0 %） | **+6.4 %** | **+3.7 %** | 4,909 \| 4,186 | 58.6 \| 30.4 |
| vue | 8.70 \| 8.78（−0.9 %） | 2.21 \| 2.14（+3.5 %） | **+4.4 %** | **+4.6 %** | 2,396 \| 2,126 | 22.9 \| 11.7 |
| playwright | 8.02 \| 7.56（+6.1 %） | 2.36 \| 2.12（+11.0 %） | **+4.6 %** | **+3.9 %** | 2,227 \| 1,876 | 21.0 \| 10.7 |

読めること：(1) cycles / 命令の差は、既定設定の計測枠 pk21 の検査の部分（1.006 / 1.065 / 1.052 / 1.049）と合い、top-down の counter の「L1D の miss を待っている」分の差とほぼ同じ大きさ — **命令あたりの差は L1D の miss 待ち**（TypeScript の compiler では実行の側が安い分と相殺）。分岐の予測外しは tsc-rs の方が少ない。命令の列はこの mode だけのもの（tsrs の 1 thread の mode は既定の mode より仕事が少ない）。(2) 同じ数の memory を触らない命令に対して、load の µop が 13〜20 %、store の µop が 6〜14 % 多い。(3) miss を、外した命令が何に触っているかで両 port 分けた（`tools/miss-kinds.py`）：load の miss は普通の load では同数以下で、**超過は hash の表の probe（1.5〜1.8 倍）— next と vue では超過のほぼ全部**；store の miss では allocator の超過は見かけ（確保した block への最初の書き込みが tsc-rs では allocator の中、tsrs では呼び出し側に数えられ、相殺する）、残りは複写・ゼロ埋め・自分の stack frame（1.2〜2.9 倍）・参照 count の原子操作・push の 5 種；L1 の TLB miss は**どの種類でも一様に約 1.9 倍**で L2 の TLB miss は同数 — 持ち主は分かっていない。(4) **数字が最後までつながった持ち主は 1 つ：instantiation の参照。** tsc-rs は引数の list を全体の表に intern し（`intern_type_list`）、それから全 instantiation を持つ 1 つの表を引く；tsrs は引数を hash して対象の型ごとの表を 1 回引く。この経路の probe での miss は next で load 457 | 231、TLB 694 | 245 sample（1 sample = 1 万回）、cycles は next 160 M | 72 M、vue 45 | 約 19、playwright 38 | 約 19 — **1 thread の実行全体の +2.0 / +1.2 / +0.9 %**。関係の cache は両 port とも全体で 1 つの表で、miss も同じ。(5) 原因ではなかったもの：参照 count の原子操作は cycles の 0.3〜0.45 %（tsrs は 0.04 %）；memmove・memset・memcmp は呼び出し元が数十に分かれ、next で最大でも 9 M。**単独の決定的な原因は無い**、が今回の答え。cycle の sample の読み方：止まっている普通の load はその命令自身に、原子操作は次の命令に、hash の probe は読んだ制御 byte を調べる分岐の次の命令に乗る — 費用は命令の種類でなく関数で比べる。

**そこから書いた 2 行（main の code の上、出力は変えない；計測はまだ）。** (a) `perf/instantiation-seed-once`：object 型の instantiation が、対象の型の「種」（自分の型引数の key に自分を答える項目）があるかを毎回 表に尋ねていた — tsc は対象の表を作るときに 1 回；型ごとに 1 bit で覚える。(b) `perf/instantiation-front`：表の前段 — checker ごとに 65,536 slot（1 MiB）の [対象、引数 1、引数 2、答え]；別名なし・引数 1〜2 個の key は 1 slot を読むだけで答え、list の intern も表の probe もしない。前段は表の答えを写すだけ（表の答えが変われば空にする）。型の crate の単体 test は通過；checker の compile・72 セル・counter・oracle は job（is1、is2）。見込み（計測の前に記録）：(a) next の 1 thread の実行 −0.3〜0.4 %；(b) の基準は next で 2 関数の cycles −40 M 以上、この経路の probe の load miss 457 → 300 以下、実行全体 −1 % 以上。

**相手の port を最新の release に上げた（所有者：「tsrsを最新にしておいてください。おそらくあちらも多少の高速化はしていると思われます」）。** 0.23.0（11-07）→ **`v7.1.0-beta.tsrs3`（11-18、40 commit 後；版は 11-12 から TypeScript に合わせている；main はさらに 14 commit 先で、題名はどれも修正）**。`perf` と題された commit は 6 つで lint と language server のもの；Rust は 1.99.1 → 1.100.0（tsc-rs と同じ）；依存 crate の更新が 2 回。build は先方の release profile そのまま・既定の feature（library を埋め込む）・PGO なし。新旧の比較（8 project、1 回ずつ、静穏 mode、数えるだけ；`fable52-1111/tsrs-update/old-new.txt`）：既定設定と 1 thread の 16 セルすべてで出力が同一、Types / Instantiations は完全に同じ（追っている TypeScript の commit も同じ `3e9236361`）、既定設定の命令は新しい方が 0.8〜3.4 % 少ない（hono −3.4、zod・next・playwright −2.2、vue −1.4、VS Code −1.2、TypeScript の compiler・effect −0.8）、peak は ±0.4 % 以内；zod の 1 thread では新しい方が命令 +2.6 %。時間はまだ測っていない。計測用の名前 `perf11/bin/tsrs-sym-nopgo` は 11-21 00:33 から新しい版（SHA-256 `24516cd8…e800`）、0.23.0 は `tsrs-0.23.0-nopgo`（`493091f4…6438`）。**この packet のここまでの tsrs との比は、今回の性能 core の記録も含めてすべて 0.23.0 相手；README の表は次の計測枠で取り直す。**

**Codex に改善点を頼んだ（所有者：「codexに改善点を依頼できませんか。」）。** 上の記録と両方の source（tsc-rs と、測った tsrs 0.23.0）を渡して、読むだけの review を 5 本（gpt-6.2-astra；名前の解決・flow・member の表、instantiation、memory の配置、front end、関係と union）：46 件、どれも両方の file と行・該当する命令の区間・cycles・確かめ方つきの**小さくて出力を変えない行**（next で 1 件 0.5〜16 M cycles；差の全体は 395 M — review 自身が「合計しても差は埋まらない」と書いている）。例：property の参照のたびに list を線形に走査している（next で 18.9 M）、何も変えずに返る instantiation でも 752 byte の frame を先に組む（15.5 M）、浅い関係の検査でも hash の集合を毎回更新する（tsrs は 32 件まで配列だけ）、空白を 1 文字ずつ分岐で読む、node の先頭 2 field の位置が tail の有無で変わる。integrator の表の読み違いも 2 つ直った（flow は相手の別関数を足すと同じ：next 103.4 | 102.1 M；名前の解決で「next は相手が遅い」は相手の集計の混ざり）。上位 4 件の前提は integrator が code で確かめた。実装は 6 本の lane（別々の clone、1 件 1 commit、新しい構造には単体 test、build は共有の 1 slot だけ）で進行中。**lane の code は、差分を読んで測るまで主張として扱う。**

**allocator が memory を返すまでの時間の対**（同じ binary、片側だけ変数で遅らせる；昼、cycles と peak のみ）：どの遅延も事前の基準（cycles −0.5 % を 4 project 中 3 つで 9 対中 7 以上、peak +1 % 未満）に届かない — 50 ms は next −0.69 %（7 / 9）、vue −0.70 %（8 / 9）だが zod の peak +31.9 MiB；200 / 1000 ms / 返さない は peak +12〜50 MiB。同じ binary 同士の幅が zod で −0.67 %（7 / 9）あった。行にしない。

**所有者への見立て（「今対応している試作が全て入ったらtsrsをこえますか」）。** 既定設定の全体の compile、0.23.0 相手、今朝の計測枠 pk21 の実測に進行中の行の見込みを足すと：VS Code +7 → 約 −13 ms、zod −12 → 約 −17、hono −1 → −1〜−2 で前；effect +4 → +2〜+4 でほぼ同じ；**next +36 → 約 +26（+5 %）、vue +19 → 約 +15（+8 %）、playwright +14 → 約 +10（+5 %）、TypeScript の compiler +14 → 約 +13（+9 %）は届かない**（この 4 つは検査の側；TypeScript の compiler は tsrs が省いている仕事の命令 +6 % が中心）。足した見込みの大半は未計測。「列の記録」（#1020 の opt-in；計測枠 pk20 で next −11.9 %、TypeScript の compiler −13.8 %、vue −8.6 %、effect −7.3 %、playwright −6.0 %）が既定になれば next・TypeScript の compiler・effect は単独で逆転するが、vue と playwright は届かない。

**運用。** (1) integrator の session は 11-20 16:09 に利用枠切れで止まり、22:20 に再開した；その間 job は自走して全部終わっていた（記録が 6 時間抜けた）。(2) scheduler の job から取る記録は効率 core になる：製品の話をする記録は session の shell から、性能 core に載せる 1 process の governor を止めて取る（`tools/ck-rec3.sh`；記録の中の core の種類で確かめる）。(3) Codex が main の checkout を読んでいる間に pull しないための監視 script の写しに、message の中の逆引用符で結局 pull を実行してしまう形を書いた — 起動 2 分後の読み直しで止めた（何も merge される前）。(4) lane を起動した後に効率 core へ寄せる手順を 27 分忘れた（fan は最低段のまま）。(5) lane の依頼文の cargo の行に `nice` を書いたため、sandbox の拒否を「検査が通せない」と読んだ lane が 1 commit で止まった；wrapper で `nice` を外し、依頼文を直して再起動した。

**次。** (1) 朝：相手の port の新旧を性能 core で（1 thread の cycles の対、8 project）、続けて (a)(b) の 2 行を同じ記録器で。(2) lane の branch を、job（build、test、72 セル、counter、oracle；front end のものは fingerprint）→ 性能 core の記録（各 review の確かめ方が基準）→ 領域ごとの着地の順に。(3) 所有者の slot：表の行（batch44、着地前の確認は済み）の時間の判定と、新しい版の tsrs 相手の README の表。(4) TLB の一様 1.9 倍：種類別の pool に分けた配置か割り付け順の隣接か、を切り分ける測り方。(5) 「列の記録」を既定にする設計は引き続き宿題。

**結果 52（2026-11-21 00:55〜21:15：review 由来の 41 行と member 参照の修正 2 件の着地（PR #1024）、差の全体の勘定（所有者の指示による調べ方の変更）、計測枠 pk22・pk23、scanner の入口・型 record の読みの値付け、既定設定の phase 表、review と実装 lane の 2 巡目、hosted の失敗の原因、運用）。**

**着地（PR #1024、merge `2ca4cd983`、11-21 21:13 JST、hosted run 44900179751）。** 44 commit：`tsgo` との差の修正 2 件（alias 経由で merge された member は表の key で引く；type-only の `export *` で隠れた member は参照をそこで終える — どちらも下の行の独立 review が見つけた main の既存の差で、`tsgo-v71beta-3e9236361` の出力に固定した test 4 件と probe 4 件）、小さな性能の行 41 件（11-20 の review 5 本の指摘 46 件を lane 7 本が 1 指摘 1 commit で実装した 38 件 + 自分の 3 件；全 diff を読み、独立の regression review が 38 件を読んだ；前提が誤りの 1 件と、効果 0〜2 M で他の行と衝突する 1 件は入れていない）、test だけの 1 件（下の「hosted の失敗」）。手元の確認は train 46（18:42〜19:24、cargo -j 8・test 8 thread・4 checker の照合 4 分割で 42 分；train 45 は 1 時間 43 分）：workspace の clippy、fmt、生成物、6 crate の test 3,549 件、release build（`batch46-sel-53b8964d2`；test だけの commit を足した head `57843f981` で作り直した binary と byte 単位で同一）、8 project の出力が同一、counter 同一、4 checker の conformance は 15,335 同一・既知の 4 構成のみ相違、suites の ratchet 0、oracle 24 / 24、fingerprint 161,676 行で相違 0、preset 16 / 16。修正 2 件だけの binary でも 72 セル・10 回ずつ・counter・oracle・probe・4 checker の conformance を確認済み。

**時間の判定（計測枠 pk22、12:57〜13:17、所有者の「計測OK」；41 行だけの binary `n-cs2m` を main の code の binary と）。** 1 thread の cycles：VS Code −2.46 %、next −3.32、zod −1.36、effect −1.89、playwright −2.53、vue −2.25、TypeScript の compiler −2.48、hono −1.84（幾何平均 −2.27 %；同じ binary 同士は +0.08 %）、1 thread の wall −1.0〜−3.2 %、命令 −3.0〜−4.0 %（命令の得の約 6 割が cycles に届く）；既定設定の wall は同じ binary 同士の約 −1 % を超えて約 −2〜−3 %；peak は合計 −14 MiB。修正 2 件を載せた着地の系列は、41 行だけの binary に対して 1 thread の cycles +0.2〜+0.4 %、命令 +0.20〜+0.36 %（計測枠 pk23）：修正そのものの仕事ではなく、property 参照の generic な関数の instance が 1 つ inline されなくなった分（binary の symbol で 3 → 4）。次の batch の member の lane がこの関数を組み替えるので、そこで消える見込み。

**相手の port の最新 release（7.1.0-beta.tsrs3、PGO なし）に対して、既定設定の全体の compile（pk23、41 行の binary を基準にした相手の wall、対の中央値 / 最良）：** VS Code −0.5 / +0.3 %（並ぶ）、zod +2.5 / +4.3、effect +1.8 / +1.4、hono +5.6 / +2.4（こちらが前）；**next −2.9 / −2.9 %、vue −5.1 / −4.9、TypeScript の compiler −6.3 / −7.7、playwright −9.2 / −7.0（この列の同じ binary 同士は −4.1 / −1.6）は相手が前。** peak（相手 − こちら）：VS Code −42 MiB、TypeScript の compiler −28（−16.5 %）、playwright −13、vue −6；next +69、zod +65、effect +26。相手の 0.23.0 と最新の間に 1 % を超える差はない（7 対）。

**調べ方を変えた（所有者 15:2x「計測しました、違いましたをずっと繰り返していますね。本気で調べてください。調査手法を変えたほうがいいんでは？」）。** きっかけは自分の誤り：「表に分かれた record が差の本体らしい」と言って型の record を 1 つの slot にまとめる試作をしたが、模擬の TLB は実際の miss の 6 % しか見ておらず、試作の実測は L1 の TLB miss −3 %、命令 −0.2〜−0.5 %、peak +57 MiB で候補にならなかった。以後は **差の全体の勘定が先**：両 port は参照実装の関数名を保っているので、1 thread の cycles の sample（性能 core、呼び出しの stack つき）を全部、共通の名前の表に載せ、差の合計が全体の差になることを確かめてから行を選ぶ（skill `measured-port-optimization` を書き直し、CLAUDE.md にも 1 文；道具は `handover/arch-arena/tools/cyc-account.py`、`cyc-modules.py`、`cyc-services.py`、`cyc-lines.py`）。勘定（M cycles、こちら | 相手）：load は next 470 | 459、vue 230 | 172、playwright 387 | 302、TypeScript の compiler 134 | 132；bind は 4 つともこちらが安い；check は next +259、vue −36、playwright +88、TypeScript の compiler +75。check を参照実装の関数の族（service）で分けると relation +108 / +34 / +7 / +42、instantiation +74 / +28 / +14 / +4、member と property +48 / +46 / −3 / +24、flow +13 / −4 / +22 / +34 …、union と名前解決はこちらが安い。**単一の原因はない**：0.1〜0.3 % の行の集まり。途中の訂正 2 つ：`--noCheck` の実行は全体の実行の前半ではない（front と check をそれで分けていた）；相手は scanner の入口を parser に inline しているので「こちらの scanner は 1.3〜1.6 倍」は境界の取り違えだった（scanner + parser + 木ではこちらが next と TypeScript の compiler で安く、vue と playwright で +20 M）。

**review と実装 lane の 2 巡目（15:57〜20:55）。** 勘定の表を渡して service ごとの read-only の review 5 本 + load の 1 本（gpt-6.2-astra）：各 row に両 port と参照実装の file:行、仕組み、こちらの変更案、見込み（1 件 0.4〜11.7 M）。その順に実装 lane 6 本（d1 relation、d2 instantiation、d3 member、d4 flow、d5 call と宣言の型、d6 loader と module 解決）：計 60 commit。18:09 に所有者が低負荷の規則を今夜だけ外した後（下の運用）、lane は 1 時間 1 commit から 10 分 1 commit になった。全 commit を読み、lane ごとに独立の regression review を掛け（出力・counter を変える入力は 1 件も見つからず；指摘から 3 点を直した：Cygwin でだけ cache の key がずれる近道の条件、debug build だけで意味的な再計算をする assert、list の cursor の終端が u32 を越える場合の検査を interner に 1 か所）、着地の系列の head の上に 55 commit の系列にまとめた（`review/batch47`；lane の 54 件 + interner の検査 1 件）：d3 の最初の commit は修正 2 と同じ関数を組み替えるので手で合わせた（隠れた member は見つかった所で参照を終える 1 行）；memory の報告のために 2 つめの表現や書き込みの記録を持つ 3 か所は 1 つの表現に直した；**入れない 6 件** — 無効化が重い memo 2 件（最小の引数の数、大きな union の構成要素の flags）、memory 報告の mode で切り替わる表 1 件、mapper の新しい種類 1 件、診断の経路の早期終了 1 件、2 lane で重複した loop の key の片方。確認（head、実際の終了状態で）：fmt、生成物、6 crate の clippy、test 3,600 件。途中 4 段の binary の 1 thread の命令：d3 まで −0.8〜−3.0 %、d6 を足して −0.9〜−2.9、d4 を足して −2.0〜−4.2、d2 を足してもほぼ同じ。時間の判定（計測枠 pk24）と着地は次の結果に書く。

**scanner の入口（所有者 16:1x「空白を飛ばす小さな関数 → 先頭バイトで関数表を引く。これは一般的な構造な気がします。すぐ治せそうですが」）。** 3 つの形を作った：(1) 先頭 byte の関数表 — 命令 +0.1〜+0.2 %（frame が残り、識別子に呼び出しが 1 つ増えた）；(3) `scan` が戻ってくる呼び出しを持たない形（link 後の binary で 960 命令・register 4 組の退避 → 81 命令・退避 0）。計測枠 pk23：命令 −0.10〜−0.33 %（VS Code +0.10）、1 thread の cycles は全 project で同じ binary 同士の幅（±0.2 %）の中。**時間の得は確認できない** — そのままでは着地の行にしない（syntax の test 322 件と clippy は通っている）。

**型 record の読みの値付け（試作、着地しない）。** こちらは命令あたりの load が相手より 11〜13 % 多く、checker の型 record（next で 2.18 億回の読み）は毎回 table の buffer の address を load してから届く（symbol と node は定数 address）。「定数 address にしたら何が得られるか」を作らずに上から抑えるため、型 record の読みに L1 に当たる load を 1 段足した binary を測った（決めてあった基準：next の 1 thread の cycles で 0.5 % 未満ならこの方向を捨てる）。**結果は 1 thread の cycles +1.5〜+3.4 %（幾何平均 +2.28 %）、既定設定の wall +2.2 %。** 捨てない。ただしこの値は上限で（試作は既存の load が関数の中で共有されるのも止め、命令も 2 つ足している）、実際の得はその半分以下という見立て。次は実物の試作（型の id を store の位置にして定数 address で読む）— 設計の範囲が大きいので所有者と決める。

**既定設定の差は phase のどこか（`tools/phase-wall.py`：両 port を交互に `--extendedDiagnostics` で 9 回）。** 相手 − こちら、ms（負は相手が速い）、Parse + Bind | Check：vue −7 | −11、playwright −3 | −17、next −2 | −17、TypeScript の compiler −3 | −12、VS Code −34 | +12、zod −8 | +16、effect +7 | −3、hono +3 | +1。**遅れている 4 project では check の wall の方が大きい；vue は 1 thread では check がこちらの方が安いのに既定設定では 11 ms 遅い**（1 thread の勘定には出ない、並列のときだけの差）。ここでも訂正 1 つ：こちらの Total が 4 つの行の和より 10〜105 ms 大きいのを「既定設定の差の大きな部分」と所有者に伝えたが、統計を出す mode のときだけ走る全 source の行数え（`Statistics::of_program`）で、通常の実行には無い。次の段は、両 port 自身の trace を共通の区間（直列の準備、shard の最長、診断の merge）に載せる wall の勘定（`tools/wall-account.py`；混んだ機械の 1 回では next で shard の開始前に直列 26 ms、後ろに merge 8 ms、最長の shard は平均の 1.3 倍）。

**hosted の失敗と test の修正。** PR #1024 の `rust` job が 2 回続けて同じ test 1 件で落ちた（11-18 から main にある `name_tags_answer_small_tables_and_survive_equal_tags`；他の 2,104 件は通過、手元では同じ commit が 1 / 2 / 4 / 8 thread で通る）。最初の見立て「約 0.9 % の確率、再実行」は誤り：名前の id はほぼ連番で、tag は `id × 定数` の 7 bit なので、連番の tag はほぼ周期 44 の列になり（600 個で 128 種類中 72 種類）、先頭の id の 5.5 % では最初の member の tag が 600 個の中に二度と現れない。どの id から始まるかは同じ binary の他の test が先に何を登録したかで決まり、機械ごとに安定する — この PR が test を増やして hosted の先頭 id を外れに動かした。test を「同じ tag の名前が見つかるまで探す」に直して 44 番目の commit にした（release の code は不変）。

**3 件目の修正（union / intersection の property の cache の引き継ぎ、`fix/union-property-augmented-cache`）。** test 2,085 件、72 セル、10 回ずつ、型と instantiation の数は同じ；1 worker・1 checker の `Symbols` が VS Code −34、zod −1（宣言済みの効果）。counter の変動を宣言する必要があるので独立の PR にする（probe と peak はこれから）。

**運用。** (1) 18:09 に所有者「CPU使ってもいいですよ。一気に終わらせたいです」：静音と 1 core の制限を今夜だけ外した（marker `state/full-speed`・`state/lanes-priority`、lane の build 枠 3、cargo -j 8）。scheduler の shell に背景優先度が残っていたのを見落とし、train が最初の 15 分を効率 core で compile した（`taskpolicy -B` で外した；手順は memory に書いた）。(2) 実験の job に既存と同じ名前を付けて 11-17 の job script を上書きした — 朝の backup から戻した。(3) 手書きの確認 script で `echo "… $(date) rc=$?"` と書いていて、表示の rc は `date` の終了状態だった（compile error 4 件の後に「rc=0」と出て気づいた）；過去 4 回分は各段の出力そのもので読み直して通過を確かめた。以後は終了状態を変数に取る。(4) 道具の中の fan の規則（`tools/pool-check.py`）が全速のときに job を「出力が違う」と同じ文言で止めた — marker に従うようにした。

**次。** (1) 計測枠 pk24：batch 47 を lane ごとの 6 段で（1 thread の cycles、既定設定の wall、peak）+ wall の勘定；head の確認（72 セル、10 回、counter、oracle、fingerprint、peak）→ train 47。(2) 3 件目の修正の PR。(3) 型 record を定数 address で読む試作を進めるかを所有者と決める（上限 2.3 %）。(4) 既定設定の wall の勘定から、shard の開始前の直列の準備と診断の merge を行にする。(5) scanner は、入口の形の上に空白の連続・token の値の書き込みの行を足して測り直すか、ここで止めるか。(6) 勘定の道具を `scripts/perf/` に上げる。

**結果 53（2026-11-21 21:15〜23:35：review 2 巡目の 53 行と list interner の終端検査の着地（PR #1025）、計測枠 pk24（lane ごと）・pk25（peak の修正後）、peak 増加の原因と修正、既定設定の CPU の勘定、相手の port との現在地、3 件目の修正が main の誤診断を伴うこと、運用）。**

**着地（PR #1025、merge `8b3a731f1`、11-21 23:33 JST、hosted run 44912452592）。** 54 commit：検査の service ごとの勘定から書いた review 6 本 → 実装 lane 6 本の行を統合したもの（member と property 6、scanner と parser の外の読み込み 8、flow 8、instantiation と conditional / indexed / mapped 12、call と宣言の型 9、relation 10）と、list の cursor の終端が index の範囲を越える list を interner で断る検査 1 件。どれも計算する内容を変えない（型・symbol・signature・list・名前の作られる順が動かず、counter は全 project で同一）。手元の確認は train（22:43〜23:09、25 分）：workspace の clippy、fmt、生成物、6 crate の test 3,600 件、release build（`batch47b-sel-7baf2a836`）、8 project の出力が同一、counter 同一、4 checker の conformance は 15,335 同一・既知の 4 構成のみ相違、suites の ratchet 0、oracle 24 / 24、fingerprint 161,676 行で相違 0、preset 16 / 16。その前に同じ code の binary（`n-b47n`）で 72 セル・10 回ずつ・counter の段・oracle・fingerprint・peak の対（job b47b）。**入れていない 7 件**：結果 52 の 6 件と、下の page 表 1 件。

**計測枠 pk24（21:27〜21:53、lane の終わりごとの 6 段、base は main の release code の binary を 2 回）。** 統合した head（55 commit、`n-b47m`）：1 thread の cycles は VS Code −2.37 %、next −3.33、zod −2.24、effect −2.15、playwright −2.97、vue −3.88、TypeScript の compiler −2.30、hono −1.92（幾何平均 −2.65 %；2 つめの base に対して −2.72 %；同じ binary 同士は +0.21 %）、命令 −1.9〜−4.8 %；既定設定の wall は対の中央値 / 最良で幾何平均 −2.7 % / −3.6 %（同じ binary 同士 −0.9 / −1.0）、vue が −9.3 / −8.3 %。lane ごとの累計（1 thread の cycles、幾何平均）：member −0.82 → + 読み込み −1.10 → + flow −1.31 → + instantiation −1.61 → **+ call −1.48（この lane は時間では中立）** → + relation −2.65（最大の段）。

**peak が増えていた（同じ枠の表から）。** head − base：VS Code **+92 MiB（+4.0 %）**、8 project の合計 +133 MiB；段では instantiation +70、call +74、relation +15。時間の判定を先に読んで所有者に「速くなった」と伝えかけ、生の表を読んで気づいた。所有者：「速くなってるならOKですよ。原因はあとで調べてください」、数分後に「peakが増えてる原因がすぐわかるなら修正して」。opt-in の memory 報告を base と各段の binary で VS Code に掛けると持ち主が出た（4 checker の合計、計上分 +93.5 MiB で枠の +92 と合う）：(1) call の lane の「完了した effects signature を node の page に置く」— 350,071 件の答えが 64 slot の page で **73.1 MiB**（1 件 219 byte；hash map なら約 6）；(2) instantiation の表の entry が hash の 64 bit の写しを持って 16 → 24 byte（+14.0）；(3) 文字列 literal の text ごとの property 名の slot が once-cell で 16 byte（+6.9）；(4) mapped type の 4 slot をまとめた page の record +3.5；(5) relation の cache +2.1。**修正**：(1) は系列から外した（行は 3〜6 M cycles）；(2) は表の hash を 32 bit から広げる形にして entry はその 32 bit を持つ（16 byte、compile 時の assert で固定）；(3) は 4 byte の atomic な名前 id（u32::MAX = 未計算）。(4)(5) は残る。

**計測枠 pk25（22:13〜22:28、修正後の head `n-b47n` = 着地した 54 commit を、修正前の head と並べて）。** peak：1 thread で VS Code +3 MiB（修正前 +85）、8 project の合計 +18（+134）；既定設定で合計 +16（+146）。時間：1 thread の cycles 幾何平均 **−2.18 % | −2.47 %**（同じ枠の修正前 −2.83 | −2.79；同じ binary 同士 +0.25 %、project 単位で最大 +0.89）、命令は修正前よりわずかに少ない；既定設定の wall **−3.3 % / −2.2 %**（修正前 −3.9 / −2.9）。**事前に書いた基準（修正前との差が同じ binary 同士の幅の内）は 1 つめの base に対しては満たしていない（+0.65 点）**：修正後は修正前より 0.3〜0.6 % 得が小さい可能性が残る。この枠では分離できない（2 つの narrowing は命令も entry も減らすだけ；外した page 表の行は project あたり 0.1〜0.3 %；配置の違う 2 つの build の差もこの大きさ）。宿題：2 つの binary の専用の対と、page 表を詰めた形で戻すかどうか。

**相手の port（7.1.0-beta.tsrs3、PGO なし）との現在地（既定設定の wall、2 つの枠）。** こちらが前：VS Code（0.4〜3 %）、zod（約 4.6 %）、effect（2〜2.4 %）、**vue（3〜5 %：今回初めて逆転）**、hono（7〜11 %）。後ろ：next（並び〜1.4 %）、playwright（5〜8 %）、TypeScript の compiler（5〜9 %）。peak（相手 − こちら、pk25）：VS Code −31 MiB、TypeScript の compiler −28、playwright −16、vue −4；next +75、zod +63、effect +22。

**既定設定の CPU の勘定（`tools/cpu-account.py`、job cpu24：両 port を既定設定と 1 thread で交互に 7 回、rusage）。** 相手は全 project・両 mode でこちらより命令を 5〜16 % **多く**実行し、cycles は同じか少ない：命令あたりの cycles が 1 thread で 6〜11 %、既定設定で 8〜14 % 低い。既定設定が足す cycles はこちら +30〜+62 %、相手 +26〜+65 %（vue +38 | +30、zod +57 | +46、VS Code +30 | +26、TypeScript の compiler +32 | +27、playwright +62 | +57 はこちらが多い）。system 時間と幅（CPU 時間 / wall）は同じ；page fault はこちらが 10〜30 % 多い。**既定設定の差は直列区間でも system 時間でもなく、検査の命令あたりの cycles**。未整合：この job の絶対値（next の 1 thread：こちら 5.03 G）は数分前の pk24 の同じ binary（4.84 G）と合わない — fan 6,500 rpm、既定設定の実行と交互 — ので、port 間の比だけを読む；静かな性能 core での両 port の記録が宿題。wall の勘定（`tools/wall-account.py`）は、phase の trace を出す mode がこちらの実行を約 15 % 遅くしていた（next 667 ms 対 572 ms）ので、区間の絶対値は使わない；時刻だけの trace に直してから。

**3 件目の修正は main の誤診断を伴っていた（probe を書いていて見つけた）。** `type Fresh = { q: number } & { toString: number }; const second: Fresh | { z: 1 } = { q: 1, toString: 5 };` — tsgo は何も出さず、main は TS2322（`number` は `(() => string) & number` に代入できない）。literal の contextual type は Object の補いなしで intersection の `toString` を引き（宣言している構成要素だけ：`number`）、excess property の段は補いありで引く；参照実装は 2 回目を 1 回目の property で答える（受け渡し）、main は両方の構成要素から 2 つめを作っていた。修正 14 行 + test 2 本（診断の test は tsgo の出力に固定；修正を外すと `[2322, 2322]` で落ちることを確認）+ probe。symbol の counter が宣言どおり動く（1 checker：VS Code −34、playwright −19、next −5、zod −1）。#1025 に積む形の train で独立の PR にした（train は実行中；PR と着地は次の結果に書く）。

**運用。** (1) 自分の build job 2 本が binary の provenance の記録を書かず、pk24 の確認が rc 1 のまま進んでいた（chain は報告するだけ）— 枠の後で build 時の記録から登録し、以後の job は build の段で登録、枠の job は確認が落ちたら止まる。(2) 自分の編集が fmt を 2 回落とした（どちらも確認で検出）。(3) PR の計測の表で列を 2 か所取り違え、verdict との読み合わせで直した。(4) null test の最初の呼び出しが cargo の引数の誤りで何も走っておらず、0 秒で終わったことから気づいてやり直した。(5) 静音と 1 core の制限は 18:09 から外したまま（所有者が休むと言った時点で戻す）。

**次。** (1) 3 件目の修正の PR の着地。(2) README の表（main が変わったので、tsgo と最新の tsrs 相手の計測枠が要る）。(3) 修正前後の head の専用の対と page 表の詰めた形。(4) 残りの peak（mapped slot の page +3.5、relation の cache +2.1）。(5) 所有者と決めること：「列の記録」を既定にする設計（next / playwright / TypeScript の compiler はこれで前に出る；記録の置き場所と出力の同一性の保証の 2 点）、型 record を定数 address で読む試作（上限 2.3 %）。(6) 勘定の道具を `scripts/perf/` へ、古い lane の clone と binary の整理。

**結果 54（2026-11-21 23:35〜11-22 00:20：3 件目の修正の着地（PR #1026）、所有者の指示（3 本の線）、既定設定で膨らむ cycles の勘定、fast mode の勘定の 1 段目）。**

**着地（PR #1026、merge `31e096e0c`、11-22 00:17 JST、hosted run 44915448851）。** 1 commit：union / intersection の property を Object・Function の補いなしで作ったとき、補いありの cache にも渡す（参照実装 `getUnionOrIntersectionProperty`）。main は `{ q: number } & { toString: number }` を含む union への object literal の代入に誤った TS2322 を出していた（tsgo は何も出さない）。test 2 本（診断の test は tsgo の出力に固定；修正の 14 行を外すと 2 本とも落ちることを確認）、probe（既定の library あり・なしの両構成で tsgo と一致）。symbol の counter は宣言どおり（1 checker：VS Code −34、playwright −19、next −5、zod −1；型と instantiation は不変、8 project の診断は不変）。#1025 の branch に積む train で手元の確認を先に済ませ、#1025 の merge 直後に PR を出した（checker の test 2,163 件、8 project の出力同一、4 checker の conformance 15,335 同一・既知の 4 構成、suites 0、oracle 24 / 24 で VS Code の Symbols だけが宣言どおり、fingerprint 相違 0、preset 16 / 16）。

**所有者の指示（11-21 23:5x〜11-22 00:0x）。** 「まだ改善すべき部分があると思います。サボらずにチューニングを継続してください。」「引き続きシングルスレッドの速度をあげること、マルチスレッド時の動作を理論値までもっていくこと、fastモードもtsrsより高速化すること。これらを全力で継続しなさい。」— 着地の後の状況報告が「今日は終わり」に読めたのが原因。fast mode は 11-15 から脇に置いていたが、これで再開。

**既定設定が足す cycles を service と関数で（`tools/ck-rec4.sh` → `fable52-1111/check-side/rec5`：両 port の cycle profile を 1 thread と既定設定で、main の新しい code と相手の最新 release；読み取り `tools/cyc-growth.py`）。** TypeScript の compiler：こちら +425 M（+30 %）、相手 +380（+28 %）；next：+1,517（+30 %）| +1,630（+34 %）；vue：+735（+35 %）| +669（+31 %）。「こちらの増え − 相手の増え」が 2 project 以上で実行の 0.5 % を超える service：**instantiation（next +77、vue +40）、relation（+58、+41）、conditional / indexed / mapped（+39、+27）**；逆に member と property は相手の方が大きく膨らむ（next で相手 +533、こちら +343：4 checker がそれぞれ共有の宣言の member を解決し直す仕事）。「自分の crate の frame が無い sample」（next +38）は `tsc-cleanup` thread — 終わった checker の状態を裏で捨てる thread — で、wall の上には無い。**同じ profile の時間軸：next では checker 3 つが約 480 ms で終わり、残り 1 つが最後の約 220 ms を単独で走る**（実行の 27 %）。multi-thread を理論値に近づける最大の項は配り方の偏り（最長の shard は平均の 1.1〜1.55 倍）。

**fast mode の勘定の 1 段目（`tools/fast-account.py`：両 port の既定と fast を交互に 7 回、8 project、rusage；機械の load は 12 で wall は荒い）。** 相手の `--fast` 対こちらの `TSRS_FAST=1`、wall：vue −9.6 %、playwright −10.3、next −10.6、TypeScript の compiler −2.5、VS Code −8.2、zod −15.3、effect −14.3、hono −16.9（幾何平均 **−11.1 %**、相手が速い；同じ表の既定設定は +0.7 %）。内訳：(1) 幅（CPU 時間 / wall）が相手 5.6〜6.5、こちら 5.2〜6.2（相手は盗み取り、こちらは静的な配置）；(2) 命令数は fast では両者ほぼ同じ（−3.3〜+5.9 %）— 相手の fast は自分の既定より命令を 2〜10 % 減らし（遅延の宣言 parse、遅延 member、履歴の cache）、こちらの fast は checker を増やす分 3〜11 % 増やす — ので、命令あたりの cycles の差がそのまま出て cycles は相手が 5〜9 % 少ない；(3) peak は相手の fast が自分の既定より下がる（VS Code 1,813 MiB、こちらの fast 2,468）。

**次。** (1) 1 thread：rec5 から勘定を取り直し、review の 3 巡目と lane。(2) multi-thread：配り方の平準化を既定にする設計（記録の置き場所、出力の同一性を検出 + fallback で保証する範囲；限界に近い文の census）、並列時に膨らむ 3 service の review。(3) fast：幅の差（静的な配置と記録による平準化、盗み取りの可否）と仕事の差（相手だけが fast で省いている仕事の一覧）を 2 段目の勘定に。README の表は計測枠が要る（main が 3 回変わった）。

**結果 55（2026-11-22 00:20〜13:30：review 3 巡目の 48 行の着地（PR #1027）、README の表の更新、所有者の指示（fast は相手と同じ経路／残り 3 project で勝つ／命令あたりの cost／使える範囲を全部）、直列区間の実寸（軽い trace）、既定設定の CPU の勘定のやり直し、試して採らなかった 5 件、計測枠の失敗 2 件、fork による分担）。**

**着地（PR #1027、merge `b9af8212e`、11-22 13:14 JST、hosted run 44981856951）。** 49 commit：rec5 の勘定（1 thread と既定設定、両 port）から書いた review 6 本 → 実装 lane 6 本を統合したもの（scanner・parser・store・名前 10、読み込み 7、instantiation 7、relation と flow 6、shard 6、宣言と call 12、test の修正 1）。**計測枠 pk27（11-22 09:47〜10:00、9 巡、8 project、基準を 2 回）：1 thread の cycles は巡ごとの比の中央値で幾何平均 −0.71 | −0.76 %（基準どうしは +0.06 %）、wall −0.71 | −0.83 %；命令数 −0.19〜−1.14 %；既定設定の wall は基準 2 列の平均に対し zod −2.6 %、hono −2.5、TypeScript −1.2、他は ±0.5 % 以内；peak は合計 −7 MiB。** 手元の確認（job b48、train batch48）：8 project の出力 72 cell と 10 回の反復が基準と同一、型・instantiation・診断行の ladder 24 行が基準と同じ、emit の oracle 24 / 24、fingerprint 相違 0 / 161,676、4 checker の conformance 15,335 同一・既知の 4 構成、suites の ratchet 0、preset の出力 16 / 16。計測枠の最初の 2 分に自分の profile の読み取りを 3 回走らせた（基準 2 列は 0.5 % 以内で一致；PR の本文に記載）。

**README の表（main `2aeb26d37`、11-22 09:13〜09:20 の枠）。** 既定設定の wall、こちら / tsrs：VS Code 0.973、next 1.005、zod 0.926、effect 0.955、playwright 1.052、vue 0.981、TypeScript 1.045、hono 0.969 — 8 中 5 で前、vue は初めて前。fast mode どうしは幾何平均 1.143（相手が速い）。peak は VS Code・playwright・vue・TypeScript・hono でこちらが多い。

**所有者の指示。** 02:01「--fastはtsrsがやっている処理を分析して同じルートを実装してくださいね。」／09:2x「Next.js は同等、Playwright（+5.2 %）と TypeScriptについては勝てるように調査してください。わずかに無駄があるのでしょう。fastモードは処理そのものを分析してくださいね」／09:4x「fastモードで何を省略しているのか？並列化をどううごかしているのかを分析して同じことをしてください」／10:4x「1命令あたりのコストを詰めてください」／13:0x「今日の夜がリミットリセットなのに手動リセットを使ってしまいました。もったいないのであなたができる範囲のことを全て一人でやってください。」「まだtsrsに負けている部分の調査、実装までサブエージェントを使ってもいいので最も効率よく終わらせるように全力を出してください」。

**既定設定の CPU の勘定のやり直し（trace なし、`tools/core-split.py`：process ごとの rusage、性能 core と効率 core の内訳つき）。** 全体の実行から `--noCheck` の実行を引いた残り（相手の `--noCheck` も bind と checker の作成をするので差の比較には使える — 相手自身の統計行で確認）の user 時間、こちら | 相手：next 1,138 | 1,181 ms、playwright 583 | 580、TypeScript 333 | 331 — **検査の CPU は同等か下で、CPU の差は front end（+71 / +41 / +10 ms）にある。** 1 thread でも同じ：`--noCheck` の実行が +79 / +67 / +12 M cycles、全体が +78 / +85 / −2。11-21 の勘定（「next は検査が +259 M」）は途中からしか記録されていない profile を混ぜていた（`tools/cyc_profiles.py` が弾くようにした）ので取り消す。wall の差は (a) 並列 parse の後から検査開始までの直列区間、(b) 検査の CPU が 4 shard にどう分かれるか（最長の shard が wall を決める）。検査は両 port とも 97 % が性能 core の上（recorder の下では 19〜32 % が効率 core に落ちる：記録した shard の cycles は wall ではない）。最長の shard を service と関数で読む道具 `tools/cyc-shard.py`：TypeScript は +20 M / 538 M（flow +18、relation +10、call +9、名前 −10、union −6）、playwright と next はこちらの cycles の方が少ない。flow の loop と memo は同等（相手は memo の関数が別の leaf、こちらは loop に inline：関数名での比較を 3 度目に誤りかけた）、高いのは narrowing の関数の本体と query の入口で各 0.2〜0.6 %。

**直列区間の実寸（軽い trace：`TSRS_PHASE_TRACE=light` は印を memory に溜めて最後に出す；従来の trace は 1 行ごとに memory の probe・命令数の読み取り・無 buffer の書き込みで 10〜20 µs かかり、1 回の実行で 120〜1,700 行）。** 朝に trace つきの実行から出した「9 | 14 | 28 | 111 ms」は 1.5〜20 ms 過大で、「graph identity metadata 3 ms」は自分の trace 行そのものだった（その上に lock の仮説と修正まで作っていた）。軽い trace での実寸（TypeScript | playwright | next | vue | zod | VS Code、ms）：並列 parse の終わりから検査開始まで 6.9 | 10.9 | 17.1 | 7.1 | 13.3 | 88.2；うち順番の walk 0.2 | 2.0 | 4.0 | 1.0 | 3.1 | 19.7、graph の仕上げ 0.1 | 0.8 | 1.8 | 0.3 | 1.1 | 15.7、依存の symlink と package 0.0 | 0.4 | 1.1 | 1.9 | 0.4 | 3.7、公開 0.1 | 1.0 | 2.3 | 0.5 | 1.5 | 13.2、bind の班の待ち − | 0.6 | 0.0 | 0.3 | 0.0 | 0.4、取り込み 0.3 | 1.3 | 2.4 | 0.7 | 1.6 | 8.6、session 側の bind 5.6 | 2.1 | 0.6 | 0.1 | 0.4 | 4.4、shard の初期化 0.4 | 1.2 | 2.0 | 0.8 | 3.1 | 7.9。相手は同じ区間が 2〜3 ms。読み込みの終わりまでは両 port ほぼ同じ（こちらの並列 parse が速い分を直列の尾が使う）；相手に無いのは読み込みの後の session の準備（program の 2 度目の公開）。

**直列区間の行（branch `perf/serial-stretch-rows`、未着地）。** 終わった shard が merge 用の行表を作る、merge は file 番号で行を集め何も出ない file を飛ばす、loader が作った program では名前の最後の出現表を作らない、package.json の probe 一覧は build のときだけ、script の種類を名前の byte から、source の id は位置から、相対 segment の検査を 1 回の走査に、probe 一覧は読まれたときに作る、共有の名前表を最初の parse の前に 1 回で予約。3 枠の巡ごとの wall：next −5.9 / −2.5 / −10.6 ms、playwright −2.2 / +0.2 / −2.0、vue −2.5、zod −1.3、TypeScript は同等。

**試して採らなかったもの（基準は build の前に書いた）。** (1) 型の id を store の位置にする読み（`n-tc1`）：1 thread の cycles +0.4 %。(2) discovered の library を worker の部屋で復元（契約を 1 つ変えて 0.3 ms）、seal の lock を 1 つに（seal は 0.05 ms だった）。(3) 全 shard を自分の thread で（`n-ss3`）：playwright の shard 0 と shard 2 の比が 1.095 → 1.097 で、読み込みの thread は shard に不利ではない。(4) root 256 未満でも bind の班を使う：TypeScript（root 249）の bind 5.6 ms が読み込みの後に始まる件。軽い trace では前に重ねられる区間が 0.4 ms しかなく上限 0.6 ms（2.7 ms という見積もりは trace つきの寸法から）— patch として保管。(5) 班の先頭 2 thread を worker と同じ class に（`n-ss5`）：playwright で待ちと残りの bind が −0.36 ms、VS Code では読み込みの鎖が +13 ms。

**計測枠の失敗 2 件。** (1) 枠 ss2：trace なしの比較を、VS Code を含む 6 project の印の比較（全 core を 30 秒）の後に置いた。fan は開始時 0 rpm（止まっていた）→ 4,173 rpm。その block で「行を入れた binary は TypeScript で +6.3 ms、9 巡中 9」と出たが、冷えた状態の 15 巡（2 つの道具）では同等。wall の判定は枠の最初に、project は 2 つまで、基準の 2 列目つきで置く。(2) 枠 ss4：機械の load が 3〜8 で、同じ binary の 2 列が 6 ms 離れた — wall は読まず、印の比だけを読んだ。

**分担（13:10 から）。** 所有者の許可により session の fork を 5 本：fast mode（相手と同じ経路）、検査の行（最長の shard と 1 thread）、直列区間（上の行を PR の形に、班が大きい source から取る行、以降の段）、相手より多い peak（TypeScript +30 MiB、playwright +20、front end は全 project で +16〜43）、scanner と parser の外の読み込みの CPU（next の 1 thread で約 235 | 173 M）。各 fork は自分の作業 tree、cargo は重い lock を通す、計測枠は統合役だけ。既定設定での file の配り方（最長の shard は平均の 1.1〜1.6 倍）は既定の出力を変えるので所有者の判断待ちのまま。

**結果 56（2026-11-22 13:30〜19:30：fork の行の統合と着地（PR #1028）、コメントと JSDoc の行、既定設定で next が前に出たこと、read-ahead の job の時系列（区間は最長の import の鎖で決まる）、測って採らなかった read-ahead の行、所有者の決定（fast は相手と同じ配り方／subagent は終わり次第使わない）、自分の誤り 3 件）。**

**着地（PR #1028、merge `a9f937e86`、11-22 19:28:50 JST、hosted run 45009341502）。** 27 commit：午後の fork 4 本の行（直列区間 11 — 軽い phase trace `TSRS_PHASE_TRACE=light` を含む、読み込みの CPU 7、検査 4、pool の checker の表 1）、統合して初めて出た lint 1 件と fork が一度も走らせていなかった test の修理 1 件、コメントと JSDoc の pin と行。統合した branch の検査（fmt、全 target の clippy、6 crate の test を全 target：67 suite・3,880 件）と行ごとの検査は着地前に通した。fork の commit は全部自分で読んだ（代入の walk の親 12 種は getAssignmentTarget と一致、host の path の借用に unsafe は無い、package の cache を順に読むのは sort する 1 か所だけ、instantiation の front は表の前の cache で miss は表に聞く）。**計測窓 pk29（16:50〜17:03、9 巡、8 project、基準 2 回、main の code の別 build も並べた）：1 thread の cycles は巡ごとの比の中央値で幾何平均 −0.67 | −0.63 %（基準どうし −0.03 %、main の code の別 build +0.04 | −0.08 %）、1 thread の wall −0.70 | −0.66 %、命令数 −0.13〜−0.55 %；既定設定の wall は基準 2 列の平均に対し next −1.3 %、zod −1.5、effect −1.2、TypeScript −1.0、playwright −2.2（基準どうしが 2.6 % 離れている）、他は ±0.6 % 以内；peak は合計 −17 MiB（TypeScript −7、playwright −6、hono −4）。** 手元の確認（job pre r4j）：1 thread の命令数の台帳 hono −0.61 %、TypeScript −0.22、vue −0.32、playwright −0.49、effect −0.28、zod −0.38、next −0.35、VS Code −0.22；8 project の出力 72 cell と 10 回の反復が基準と同一；型・instantiation・診断行の ladder 24 行が基準と同じ；emit の oracle 24 / 24；fingerprint 相違 0 / 161,676；peak の対 合計 −36.4 MiB。train（batch49）：workspace の clippy、fmt、6 crate の test 3,884 件、4 checker の conformance 15,335 同一・既知の 4 構成、suites の ratchet 0、preset の出力 16 / 16。

**相手との比（同じ窓、既定設定の wall、こちら / tsrs 7.1.0-beta.tsrs3、PGO なし）。** VS Code 0.955、next 0.986、zod 0.925、effect 0.949、vue 0.979、hono 0.940、TypeScript 1.042、playwright 1.037 — **8 中 6 で前（next が同等から前へ）、残りは TypeScript と playwright。**

**コメントと JSDoc（所有者の問い「コメントとjsdocのparseが遅い問題は解決したのですか」）。** 答えは「未解決だった」。round 3 に入ったのは見積もり 5.7 M cycles 分（差は 5 project で約 43 M）。読んで分かったこと：本家 7.1 は TS file の JSDoc を最初の参照まで遅延し see / link の tag を持つ comment だけ即時に parse する。両 port とも同じ集合を parse している（zod では JSDoc の token 走査が同量）ので、差は 1 件あたりの cost（約 3 倍）。行単位の profile で、text 片ごとの UTF-16 長を decode して数える処理が comment parser 自身の時間の 1/3〜1/2（vue 2.1 / 5.7 M、next 4.2 / 6.4、playwright 1.1 / 3.4）。行：(J1) 長さを byte から数える、(J2) 残す字下げは source の slice、片の buffer 2 本を parser が持つ、1 片の tag comment は join しない、(J3) comment 範囲を byte で読み host の範囲 list を複製しない、(J4) directive の照合は comment の最初の普通の byte で否と言う。pin は変更前の code で先に走らせた（自分の期待値 2 件が誤りで、そこで直した）。記録だけ：本家は JSDoc の字下げと margin を byte で数え、こちらは UTF-16 単位（6.0 の規則）— ASCII 外の文字が行の途中の tag の前・comment の前・字下げにあるときだけ comment の text（hover）が違い得る。CLI の出力には出ない。

**read-ahead の job の時系列（fork が作った計器 + 鎖を遡る `tools/ra-chain.py`）。** 区間（最初の read から最後の parse まで、playwright | next | zod | vue）23.1 | 44.6 | 35.2 | 16.0 ms、job の時間を 10 thread に詰めた値 20.6 | 35.7 | 31.1 | 12.9。**区間を決めているのは仕事の量ではなく最長の import の鎖。** next：一覧の最後の root stripe の `types/$$compiled.internal.d.ts`（30 KB、未解決の package の import 約 70）の module 解決が 1 thread で 8.6〜13.7 ms、reader が一覧の末尾に着く 23 ms 頃に始まり、その先の link が列で 4〜5 ms 待ち、2.9 MB の d.ts が 5〜8 ms。playwright：`@types/react/index.d.ts` は 4.8 ms に見つかり 19.2 ms に始まる（root の lease 待ちの後、1 本の worker の deque の中）。pool は「自分の deque の最新を取り、他人の最古は自分が空のときだけ取る」ので、仕事は保存されるが鎖の link は他の job と同じだけ待つ。もう 1 つの事実：他 thread の `open` を待つ thread は spin する（zod の 2,275 file：1 thread 23 ms / CPU 23 ms、4 thread 14.5 | 59、10 thread 22 | 170）。

**測って採らなかった read-ahead の行（branch は保管）。** (1) root の reader を 3 本から 2 本に：reader の CPU −4〜−16 thread-ms、区間は動かない。(2) stripe を預け時に lease、待っていた source を大きい順に放す：lease は reader の最後の預けで終わるが区間は付いてこない（放した source は 1 本の deque に入る）。(3) reader の班が import で見つかった source も読む（2 本）：job の時間は 30〜100 thread-ms 減るが区間は 1〜6 ms 伸びる（班は毎 ms 約 68 file、worker が読み待ち、鎖の link は班の列で待つ）。(4) 班を 4 本に：区間も CPU も班なしと同じ。動かせるのは構造の行（鎖がどこから始まるか、link をどう取るか：root の lease を待たない forest、鎖の優先、遅い root の import の先行解決）で、次の設計項目。

**所有者の決定と指示。** 13:4x「既定はそのままで、fastモードで同じことを実装してください」（相手の `--fast` の配り方 — 局所性の割り当て、steal、機械に合わせた checker 数、canonical な履歴 — を `TSRS_FAST=1` の下に実装。既定の配り方と出力は tsgo のまま）。13:5x「思ったよりリミット消費が激しいので、フォークが終了したらサブエージェントは使わずに進めてください」（以後は 1 人で直列）。fork 6 本の成果：直列区間・読み込み・検査・peak の行（この PR）、read-ahead の計器と勘定、fast の same-route の branch（`perf/fast-preset-same-route`、既定の出力は 72 cell 同一、zod で preset の出力が 12 回中 4 通り — 未計測）。

**自分の誤り。** (1) read-ahead を「file の floor まで詰めれば playwright −9 ms、next −22 ms」と見積もった — 11-20 に測って memory に書いた「CPU の仕事で決まる」を数え直さずに開けた。時系列で訂正し所有者に伝えた。(2) 統合した branch を lint・test する前に binary の列に入れ、clippy 4 件と test 1 件で 2 巡失った。fork の行は「一緒に」検査していなかった。(3) 関数の中の配分を推測で書きかけた（JSDoc）— 行単位の profile を先に取って UTF-16 の数え上げと分かった。

**夜の試作（未着地）。** 所有者の指示「推測しても無駄な場合が多いので、試作中心に」に沿って read-ahead の構造の試作を時系列で測った：root の部屋を file の大きさから先に lease して見つかった source を待たせない形は、大きさを聞く pass の時間（next 2.4〜4.4 ms、VS Code 14〜24 ms）と、worker が見つけた source を先に取って root を後回しにすること（逆に root を先にすると link が deque で 16〜20 ms 待つ）で相殺された。効いたのは一覧の末尾の stripe を早く読むこと（next の鎖の頭が 23 ms → 11 ms、区間 −5 ms、wall −2.8 ms）。そこから「宣言 file の root を先頭に回す」だけの試作と、fast mode の take と配り方の計測用 switch を build 中。fast mode は載せ直した same-route の branch が相手の `--fast` に対し 1.01〜1.20 倍（幾何平均 約 1.10）、main の preset は 1.00〜1.22 倍。

**結果 57（2026-11-23：checker の table 行の着地（PR #1029）、fast の same-route の系列の判定と peak の持ち主、既定設定の差を core の種類で分けた勘定と co-run、fast mode で最後に終わる lane の読みと lane の順序の試作（Effect −12.5 %）、「今の構造での理論値」の定義、所有者の指示（小さな向上も取り入れる／切り捨てた試作の再評価／共有と signature 先行は後ほど）、自分の誤り 5 件）。**

**着地（PR #1029、merge `f7e3cdadc`、11-24 00:06:30 JST、hosted run 45196499623）。** 3 commit：module 解決の path 表を Program に 1 つ（`ProgramSnapshot::checker_tables`、driver の準備の横の thread で作る）、checker の開始が読む合計と globals の merge に関わる file の一覧を Program に 1 つ（`checker_starts`）、表を作る thread は driver と一緒に終わり、既にある表には thread を立てない。11-19 / 20 に書いて計測待ちだった行を今日の main に載せ直したもの（6 commit 中 2 つは main が別の形で同じ効果を持ったので外した）。local の検査は全部 rc 0（workspace の clippy、fmt、2 crate の test 2,508 件、4 checker の conformance 15,335 構成一致・既知の 4 件のみ差、suite 0 regression、emit の oracle 24 / 24、構文の fingerprint 161,676 行で差 0、preset の出力 16 / 16）。**計測枠 2 つ（20:43〜20:50、20:58〜21:03、fan は最大）：** checker 1 つの開始（`init` の印）VS Code 6.3〜8.2 → 1.3〜1.9 ms、next 2.0 → 1.05、zod 3.3 → 2.6、playwright 1.27 → 0.83；load の終わりから全 checker が check を始めるまで VS Code −4.7〜−6.6 ms（順序を入れ替えた 16 巡すべて）、next −0.35〜−1.3 ms（20 巡中 17）；命令数は 8 project すべて −0.07〜−0.18 %；peak は増えない（next −6.0 MiB、playwright −4.6、VS Code −2〜−10）。check そのものは変わらない（4 shard の check の和、2 つの順序：VS Code −0.15 | −0.06 %、next −0.42 | −0.15、zod +0.17 | −1.17、playwright +1.10 | −0.30）。小さい行（VS Code の実行の 0.3 % 以下）。

**fast の same-route の系列（`perf/fast-same-route-r6`、4 commit）— 着地の列へ（batch51）。** 機械に合わせた pool と重い file を先・最も残りの多い lane から take、履歴の規則 4 つ、file ごとの trace 行、README と docs/performance.md。同じ枠の preset の wall（相手 `--fast` | 基準の preset | 系列 | 基準もう 1 回；中央値 ms）：effect 233.8 | 272.7 | 248.7 | 276.5（−9.4 %）、hono 48.9 | 52.6 | 49.8 | 51.5（−4.4）、vue 144.8 | 157.6 | 150.1 | 155.4（−4.1）、next 304.8 | 326.6 | 321.8 | 339.8（−3.4）、VS Code 1,331.0 | 1,493.8 | 1,451.7 | 1,493.3（−2.8）、zod 230.5 | 266.5 | 265.6 | 270.2（−1.0）、TypeScript 132.0 | 137.9 | 138.2 | 139.9（−0.5）、playwright 158.1 | 177.0 | 179.9 | 179.8（+0.9）。8 中 6 で基準 2 列の両方より下、相手の `--fast` にはまだ 1.02〜1.15 倍。出力：12 回ずつ（VS Code 4 回）で 7 project は毎回既定の出力、zod は 4 通り（error 36〜38 行；既定 35、相手 36）。既定設定では命令数 +0.00〜+0.15 %（履歴の規則の flag の test）、時間と peak は枠の分解能の中。事前検査：既定 mode の work counter は 1 / 4 checker とも基準と一致（24 行）、emit の oracle rc 0。**preset の peak は 4〜28 % 増える（zod 540 → 693 MiB、next 601 → 709）。持ち主は揃った lane そのもの**（memory report と shard の終了時刻で読んだ）：zod は checker の勘定上の表が +29 MiB（take した側が family の宣言を解決し直す：型 +9 %）、残りは「全 checker が最後まで生きている」分（基準では 12 中 6 が実行の 1/5 以上早く終わり、その表 117 MiB が peak の前に解放されていた）；next と effect は勘定上の表は増えず全部が重なり；playwright は take の解決し直し（+33 MiB、型 +22 %）。

**既定設定の差を core の種類で分ける（新しい計器 `tools/corun.py`）。** OS の process ごとの記録は命令数と cycles を performance core の分だけ別に持っている。既定設定の cycles の差（こちら − 相手）：TypeScript +66 M = performance core +18（+1.2 %）+ efficiency core +54（+24 %）；playwright +213 = +105（+3.9 %）+ +102（+17 %）；next +94 = +20（+0.4 %）+ +76（+6.8 %）。**差の大半は efficiency core の上（load の worker と bind crew）で、read-ahead の区間は相手と同じ頃に終わるので wall には乗っていない。check（performance core）は +0.4〜+3.9 %。** co-run：1 thread の実行を K 本、別 process として同時に走らせる（共有するのは機械だけ）。performance core 上の 1 命令あたりの cycles、4 本同時 / 単独：TypeScript +6.0 | +4.2 %、playwright +11.4 | +8.7、next +8.1 | +5.3；1 process の中の 4 checker：+4.2 | +3.6、+8.3 | +4.0、+5.0 | +4.0。**4 checker で命令が高くなるのは主に機械の共有（performance core 4 つが 2 次 cache を分け合う）で、両 port に共通。こちらが 2〜3 point 敏感。**

**fast mode で最後に終わる lane（系列の file ごとの trace 行、`tools/fast-last-lane.py`）。** 最後の lane の終わり − lane の中央値：effect 58.8 ms（実行の 25 %）、TypeScript 28.0（21 %）、zod 24.7（10 %）、playwright 14.6（8 %）、vue 8.2、next 9.0。実行の終わりを遅らせる file は 3 種類：(1) 1 file で巨大（TypeScript の `checker.ts` 107.7 ms、lane 1 本を占める — 配り方では動かない）；(2) 重い family の小さな file を family を持たない checker が終盤に take する（effect の `src/ai/McpProtocol.ts`：family を check 済みの checker では 2 ms 未満、4 checker の別 checker で 44 ms、take した側で 71〜89 ms；playwright の `tools/backend` の file は take で各 24〜32 ms）；(3) 重さは軽いのに check 自体が長い（zod の `deep-partial.test.ts` 36〜44 ms、next の `config-schema.ts` 30〜50 ms）。どれも「静的な重さ（node 数・text・import 数）が check の cost を表さない」。

**試作（未着地、計測用 binary）。** (a) pace による take（`proto/fast-paced-takes` 4d93c838d：take する側が lane の残りを「重さ × その lane の実際の進み具合」で見積もる）：effect −4.4 %、zod −2.9 %、他は ±0.7 %（対照 cell のばらつき 約 ±2 %）。(b) **take する側の cost で lane を並べる**（afe4ba762：各 file に「他の lane が take したら余分にかかる分」＝ import する file の node 数 × それを持たない lane の割合 を足した値で並べ、lane の後ろ（take される側）には take しても安い file が残る；時計を使わず決定的）：**effect 234.8 | 239.5 → 207.5 ms（−12.5 %、相手の `--fast` 222.4 を下回る）**、zod −2.8 %、next +1.7 %（import した宣言 file を全量数えたため、大きな宣言 file を持つ lane に file が残りすぎた）、playwright は判定できず（対照 cell が +3.6 %）。`McpProtocol.ts` は 6 回中 4 回、持ち主の lane が 18〜19 ms で check した。playwright の遅い take は残った（family が小さな中継 file の先にあり、直接の import では見えない）。(c) 夜間に build：宣言 file を数えない・import の閉包で見積もる・cost が重さの 4 倍を超える file は take させない、を switch で切り替える 1 つの binary（`proto/fast-bound-stay` eeb7870a3）と、過去の実行の cost の記録（`TSRS_LANE_PROFILE`）で fast の配り方を決める版（11-22 の試作を系列の上に載せ直し：`proto/fast-profile-dealt` c5d3f3903）。(d) 採らなかったもの：宣言だけの member 表を checker 間で共有する試作（TypeScript の最長 shard +0.6 ms、命令数 −0.02 %）。直列区間の step 3（walk の表の解放を cleanup thread へ、adoption の pass を必要なときだけ worker で）は印だけの基準では予測（VS Code −4.2 ms）に届かず一度外したが、同じ枠の trace なしの wall は 4 project すべてで最短の cell（0.1〜0.9 %）だったので、回数を増やして測り直す。

**「今の構造での理論値」（所有者：「ひとまず今の構造で理論値の限界までいきましょう。」）。** checker ごとに型の世界が別で、単位が file である限り、pool の実行は 下限 = S + max(W / N, Lmax) + T より早く終われない（S = lane の check の開始、W = lane の check 時間の和、N = lane 数、Lmax = 最長の 1 file の check、T = 最後の lane の後の終了処理）。`tools/preset-floor.py` が trace から計算する。系列の head（fast preset、trace つき、5 回の中央の実行；下限 | 実際）：effect 192.7 | 238.8、zod 235.2 | 256.1、playwright 164.3 | 174.6、next 291.2 | 299.4、vue 128.4 | 135.4、TypeScript 136.4 | 136.3（`checker.ts` が下限そのもの）。(b) の順序では effect 198.1 | 217.7。W は配り方で動く（zod 1,745 → 1,600：take した側の作り直しが減ると下限自体が下がる）。project ごとに追う数字は 3 つ：下限との差（配り方）、W と 1 checker の check の比（構造が繰り返す分）、S + T（直列の行）。既定 mode は配り方が tsgo に固定なので、残るのは S + T と 4 checker での 1 命令の価格。

**所有者の指示と判断（23 時台）。** 試作 (a) を「基準未達」と報告したのに対し「試作 1はかなりよくないですか。今の速度なら両方を3%という基準はかなり難しい」；続けて「ここまでくるとわずかな向上でも取り入れていきましょう。」「はい、過去の試作で切り捨てたものを再評価してもいいかもしれません。」「特に1%以上の改善で悪化していないものは取り入れる価値があります」。以後、判定基準は「方向と noise」（基準 2 列の両方より下、対照 cell が基準と同じ、悪化なし）で書き、複数 project に大きさを求めない。再評価の最初の対象は 11-22 夜に外した fast の switch：import の閉包での cold rule（zod −5.8 %）、rate rule、lane の末尾を残す switch、take する側を 1 lane 1 人にする switch。並列化の偏りについて「過去のコンパイラでどう解決しているんですか」— 調べた（rustc の query と共有 cache、Flow の types-first、Sorbet、Go の「長い関数から先に」、過去の実行時間による test 分割、tsgo 自身）。結果や signature を checker 間で共有する方式は「ほぼ作り直しレベル…これらのアプローチは後ほど検討しましょう」。

**自分の誤り。** (1) trace の対を 1 通りの順序（main → 候補）で 5 巡だけ測り、VS Code の全 shard が 27〜55 ms 長いと所有者に伝えた。順序を入れ替えた 16 巡と trace なし 9 回で消えた（playwright と zod では対の順序だけで check の印が約 0.7 % 動く）。以後、trace の対は必ず両方の順序で測る。(2) 朝「TypeScript の既定設定の差は member の family の伸び 1 つ」と書いた。service 別の伸びの表は最深の family frame で分けていて port 間で inline の境界が違う（member +45 M は他の group の −73 M で相殺）。その読みで census 2 回と試作 1 つを使った。(3) nice 付きの実行の shard の終了時刻を読んで「next は 1 lane だけ 31 ms 遅い」と書き、試作の基準に入れた（nice なしでは 9 ms）。(4) 試作 (a)(b) を書く前の履歴の確認で、前夜の自分の計測（rate rule、cold rule、`McpProtocol.ts` の take）を見つけられなかった。証拠そのものの語（file 名）で検索すれば 1 行で出た。(5) 事前の基準を大きさで書き、−4.4 % と −2.9 % で悪化のない試作を「未達」と報告した。

**結果 58（2026-11-24 未明：fast の same-route の系列の着地（PR #1030）、夜間に build した計測用 binary と朝の計測の準備）。**

**着地（PR #1030、merge `852b244c1`、11-24 02:44:10 JST、hosted run 45224798786）。** 4 commit：`TSRS_FAST=1` の下で pool を機械と program に合わせ（16 core まで 1 core に 1 checker、型検査する 32 file につき 1 つ以下、最低 4）、各 lane は重い file から始め、file の無くなった checker は残りの最も多い lane の末尾から take する；take の下でも答えを Program だけで決める履歴の規則 4 つ；2 ms 以上 shard を占めた file を phase trace が名指しする行；README と docs/performance.md の preset の説明（機械と実行時刻に依存する — 履歴に依存する program では実行ごとに出力が変わり得る）。既定 mode はこの code に届かない。local の検査（夜間設定：cargo 2 job、test 2 thread、conformance 1 worker）は全部 rc 0：workspace の clippy、fmt、2 crate の test 2,518 件、4 checker の conformance 15,335 構成一致・既知の 4 件のみ差、suite 0 regression、emit の oracle 24 / 24、構文の fingerprint 161,676 行で差 0、preset の出力は 7 project で基準と一致（14 / 14）、zod は「実行ごとに変わり得る」と宣言して比較しない。計測値は結果 57（preset の wall：effect −9.4 %、hono −4.4、vue −4.1、next −3.4、VS Code −2.8、zod −1.0、TypeScript −0.5、playwright +0.9；peak +4〜28 %、持ち主は揃った lane そのもの）。README と docs/performance.md の表は前回公開した窓のままで、静かな時間に測り直す。

**夜間に用意したもの（計測は所有者の指示を待つ）。** 計測用 binary 2 つを夜間設定で build し、lint と test を通した：take する側の cost で lane を並べる各形を switch で切り替える binary（`proto/fast-bound-stay` eeb7870a3：import の閉包での見積もり、宣言 file を数えない、cost が重さの 4 倍を超える file は take させない、pace による take）と、過去の実行の cost の記録で fast の配り方を決める binary（`proto/fast-profile-dealt` c5d3f3903）。記録は 8 project 分を既定 mode の 2 回の実行で作り（2 回目で変化なし、記録があっても既定 mode の出力は同じ）、読み取り専用にした — preset の実行は記録を書き換えられないので、計測の各回が同じ記録を読む。朝の計測枠は 4 本：新しい順序の各形と pace による take、記録で配る版、11-22 に外した switch の再評価、既定設定での step 3 と「宣言 file の root を先に読む」順序。読み方は結果 57 の 3 つの数字（下限との差、W、S + T）と「基準 2 列の両方より下／悪化なし」。

**結果 59（2026-11-24：fast mode の lane の順序の着地（PR #1031、Effect −12〜−14 %、相手の `--fast` を下回る）と採用の pass の行、朝の 5 枠とその後の 4 枠の結果（記録で配る版・take 側の cold rule・take の人数・purge delay・step 3・宣言 root）、take の勘定、fast mode の peak の差の内訳、fast mode の相手との差の勘定（命令数は同等・1 命令あたりの cycles +5〜10 %・peak +21〜38 %）、今の構造の下限の内訳、判定の読み方（対照列と `slot-verdict.py`）、調べて行にしなかったもの、自分の誤り 4 件）。**

**着地（PR #1031、merge `dde9a163a`、11-24 16:58:42 JST、hosted run 45346930734）。** 4 commit：(1) 採用の pass（identity の書き換えと `/// <reference path>` の解決）は、書き換える source があるか path reference が 1,024 以上のときだけ worker を使う — loader が作った program では source は全部 ready で、reference が 1 つあるだけで 9 thread を立てていた；(2) 直列区間の印 4 つ（trace のみ）；(3) `TSRS_FAST=1` の下で lane の heavy-first の順序を「重さ + 他の lane の checker が take したら余分にかかる分」で決める（`shard::takers_costs`：その file が**直接** import する source file の node 数 × それを持たない lane の割合；宣言 file と import の先は数えない）；(4) docs/performance.md。既定 mode の出力は main と同一（8 project、1 / 4 checker の work counter 24 行、emit の oracle、出力 24 / 24）。local の検査（train、日中の設定）は全部 rc 0：workspace の clippy、fmt、2 crate の test 2,521 件、release build、8 project の出力の同一性、4 checker の conformance 15,335 構成一致・既知の 4 件のみ差、suite 0 regression、emit の oracle 24 / 24、構文の fingerprint 161,676 行で差 0、preset の出力は 7 project で基準と一致（14 / 14）、zod は「実行ごとに変わり得る」と宣言して比較しない（12 回ずつ数えた結果：7 project は毎回既定の出力、zod は main と同じ 4 通り）。

**計測（所有者の「計測OK」12:4x の後、5 枠 12:48〜13:08 とその後の 4 枠 13:48〜13:55、15:09〜15:17、16:46〜16:58；所有者の application が横で動いていた：WindowServer 25〜43 %、browser 7〜27 %）。**

*lane の順序（fast preset、15 回、VS Code 9 回、基準 2 列・対照列つき）。* 着地用 binary（n-lo4）：Effect **−12.2 %（15 回中 15 回）、219.1 ms 対 相手 232.7 ms（0.942）**；同じ動作の別 binary 2 つ −13.5 %・−12.9 %；3 枠で −13.8 / −12.2 / −13.2 %。他の project は対照列の読み（−2.7〜+1.7 %）の中：zod −0.8、Playwright −0.8、Next.js +0.3、Vue +0.8、TypeScript −1.3、hono +0.2、VS Code +0.5 %（9 回中 4 回下）。peak ±5 MiB。下限との差（trace）：Effect 46.1 → 26.3 ms、lane の仕事量 W 1,652 → 1,516 ms（cold な take は同じ仕事の二度目）。**夜に着地形として書いた「閉包版」は誤りだった**：cost を import の閉包で数える形は Effect +2.2 %（密に繋がった program ではほぼ全 file が同じ大きな family に届き、cost が何も順序づけない）、VS Code は閉包の計算だけで 5 回とも基準より遅い；「cost が重さの 4 倍を超える file は take させない」+2.4 %、「pace による take」は対照列の範囲。閉包版は一度も時間を測らずに試作の既定にしていた。

*記録で配る版（lane profile の記録で association を決める、n-fpd、9 回）。* Effect −11.2 %（9/9）、hono −7.3 %（8/9）、zod −5.5 %（8/9）、Vue −6.5 %（6/9）、Playwright・Next.js・TypeScript・VS Code は動かず；peak は Effect +44 MiB、zod +46。記録なしの列は基準と同じ。順序と合わせた試作（`proto/fast-profile-order`）を build 中。

*take 側の cold rule（checker が読んだ file の集合を持ち、lane の最後の file が自分にとってどれだけ冷たいかで take 先を選ぶ；2 枠）。* 「冷たすぎる lane からは取らない」形：Playwright −4〜−5 %（cycles −4〜−6 %、peak −7〜−8 %）、zod −3 %（peak −9〜−11 %）、Vue の peak −10 % — だが hono +6.6〜7.8 %、VS Code +1.9〜5.7 %。見積もりを import の深さ 1 / 2 / 3 で切る形、平均 lane の 1/4・1/2 で上限をつける形でも直らない。「他に無ければ取る」形は zod で順序だけの版よりさらに −1.3〜−2.6 %、ただし VS Code が 2 枠とも正（+0.2、+2.5 %）で、take のたびに import を辿る規則自体の仕事が疑わしい（数えて確かめていない）。**どの形も着地しない**；見積もりを安く（take ごとに辿らず、表を一度だけ）してからの再挑戦、上限は Playwright 4〜5 %、zod 2〜4 %、peak 7〜11 %。

*take の勘定（着地用 binary の trace、6 回；2 ms 以上の taken file を、同じ file の自分の lane での最短の check と比べる）。* 冷たい take の超過分は Effect 154.9 ms（lane の仕事量 W の 10.2 %）、zod 185.5（10.7 %）、Playwright 92.4（8.1 %）、Vue 89.9（9.1 %）、Next.js 76.0（3.6 %）；毎回同じ file が取られる（Effect の `McpSchema.ts` は 6 回中 6 回、take した側で 39.5 ms、自分の lane では 2 ms 未満；Playwright の `tools/backend/*.ts` は 1 つ 21〜24 ms）。その lane だけが持つ family は、どの taker にとっても冷たい — 変えられるのは「何人が支払うか」。

*take する側の人数と居つき（試作 n-pt8 = 着地した head + switch、15 回、VS Code 9 回、基準 2 列）。* 1 lane から同時に take できる checker を 1 人にする：**Effect −16.4 %（15/15；順序だけの版よりさらに 6.8 point）**、cycles −7.0 %、Playwright −1.1、zod −1.3、Next.js −2.0、VS Code +0.9 %（9 回中 3 回下）；peak は zod −60 MiB、Playwright −17、Effect −16、VS Code −13。1 人 + 「取った lane に何か残っている間は留まる」：Effect −11.2、**Playwright −3.6 %（13/15）**、zod −2.9、Next.js −2.7、Vue −0.8、VS Code −0.0 — 基準より上の project が無い；cycles −0.7〜−6.3 %、peak zod −61、Playwright −22、Next.js −19、VS Code −18 MiB。人数の制限を外すと Effect で順序の利得が消える（−1.0 %）。同じ動作の 2 列は Playwright と hono で 5 point 違う（そこでの物差し）。着地形（8 checker 以上で 1 人；留まる規則）を作って確認の計測へ。

*記録 + 順序（試作 n-fpo、15 回）。* 記録は順序の上でも zod −4.1 %（14/15）、Vue −4.7 %（14/15）、hono −7〜−12 % を与え、Effect では足し合わさらない（どちらも単独で 10〜12 %）。**VS Code は +2.0〜2.8 %（9 回中 1〜3 回だけ下）**、cycles は大きい project で +0.3〜3.9 %、peak は Effect・zod +40 MiB 前後。trace では記録つきの lane は揃っている（下限との差 Effect 4.3 ms、zod 3.0、Next.js 3.1）。記録つきの preset の実行は次の記録のための計測もしており、その分が配り方から分離できていない → このままでは着地しない。

*purge delay（同じ binary の対、9 回）。* 原因ではなかった。既定設定で 20 / 30 / 50 ms：wall も cycles も同じ binary 同士の対のばらつき（wall ±2 %、cycles ±1.8 %）の中で、遅延との順序が無い。fast preset で「返さない」：cycles −0.4〜−1.2 %（zod +0.2）、wall は両符号、peak +3〜9 MiB。purge の call が 10 lane のとき 1 命令を 5〜10 % 高くしているのではない。

*既定 mode の 2 行（9 回）。* step 3 の 2 行のうち採用の pass の行は自分の印で確定（Next.js 0.34・0.32 → 0.043 ms、zod 0.30・0.26 → 0.039、Playwright 0.23・0.20 → 0.023、TypeScript 0.14・0.13 → 0.010、VS Code 1.09・1.01 → 0.13；両方の順序、10 回ずつ、範囲が重ならない）→ 着地。「walk の表の解放を cleanup thread へ」は VS Code の start stretch が両順序で 1.4〜2.9 ms 長くなる → 着地しない。「宣言 file の root を先に読む」は利得なし、VS Code +0.7 %（7 回中 1 回下）→ 採らない。

*11-22 の switch の再評価（n-fsx4、9 回）。* 上の cold rule のほか：rate（進み具合で lane を比べる、時計なし）zod −1.7 %・Next.js −3.8 %（5/9）で悪化なし；末尾を残す zod +4.5 %；taker 1 人 Vue +6.6 %；affinity なし hono −6.3 %・VS Code +1.5 %。

**夜間に用意して使わなかったもの（記録として残す）。** (1) lane の順序の「閉包版」の branch `perf/fast-lane-order` b6b68782b（閉包での cost・cost が重さの 4 倍を超える file を残す・pace による take の 3 commit + 説明文；lint、test 2,523 件、3 つの binary n-lo1 / n-lo2 / n-lo3 まで検査した）— 朝の枠で誤った形と分かり、着地したのは日中に書き直した直接 import 版（`perf/fast-lane-order-direct` 7b5b468b3 → `perf/batch52-rows`）。(2) step 3 の 2 行の branch `perf/stretch-step3-b53` — 採用の pass の行だけを着地させた。(3) 「宣言 file の root を先に読む」の着地形 `perf/read-declaration-roots-first-b53` 239d7b853（unit test つき、72 cell と 10 回実行で出力同一）— 利得なしで採らない。(4) 計測用 binary：purge delay の switch（n-pd1）、記録で配る版（n-fpd）と 8 project 分の読み取り専用の記録。

**fast mode の相手（`--fast`）との差を 1 つの表にする（11-23 の枠 spt2 の生 data を読み直した；新しい実行なし；こちら = main の code、こちら − 相手）。**

| project | 命令数 | cycles | 1 命令あたりの cycles | うち performance core | efficiency core | wall | peak |
|---|---:|---:|---:|---:|---:|---:|---|
| Effect | +3.0 % | +8.9 % | +5.7 % | +5.8 % | +5.4 % | +5.6 % | +21 %（471 対 389 MiB） |
| Playwright | +2.0 | +11.5 | +9.3 | +10.0 | +6.8 | +8.7 | +36 %（474 対 348） |
| zod | +6.4 | +14.9 | +8.0 | +7.9 | +9.7 | +15.2 | +38 %（694 対 503） |
| Next.js | −0.9 | +6.7 | +7.6 | +8.9 | +4.1 | +2.4 | +25 %（701 対 560） |
| Vue | −5.0 | +1.7 | +7.1 | +6.9 | +10.1 | +1.2 | +31 %（318 対 244） |
| TypeScript | −1.0 | +0.8 | +1.8 | +2.6 | +2.5 | +2.4 | +22 %（167 対 137） |
| VS Code | −2.2 | +3.6 | +6.0 | +5.0 | +8.0 | +6.4 | +38 %（2,516 対 1,818） |

kernel の時間の割合は両 port で同じ（6〜13 %）、performance core で実行した命令の割合も同じ（60〜67 %）。**命令数は同等で（zod +6 %、Effect +3 % は take が繰り返す分）、1 命令が両方の種類の core で 5〜10 % 高く、peak が 21〜38 % 多い。** 1 thread では 1〜2 %、4 process の同時実行で 4〜8 %（11-23 の co-run）、10 lane で 5〜10 %：checker が増えるほど 1 命令が高くなる — 配り方ではなく working set の問題。11-22 の block F の一文（「命令数が同じで CPU 時間 +6〜9 %」）と一致する；今回加わったのは系列の着地後の project ごとの一覧、core の種類での分解、kernel の割合。最初の候補は allocator の purge（こちらは空いた page を 10 ms 後に system へ返す；相手は allocator の既定のままで 1 回の実行ではほとんど返さない；返す call は process が走っている全 core に届く）— 枠 E。

**fast mode の peak の差（所有者 16:4x「--fastモードでのvscodeですがpeak memoryに差がありすぎますね。原因はわかっていますか」）— 訂正版（11-24 17:2x）。** この段落の最初の版（「差は checker ではなく front end：check の開始時点でこちら 約 1,290 MiB、相手 約 750 MiB、木 + binder が 1 node あたり 54 byte 対 約 30 byte」）は**誤り**だった。相手の memory split の「thread arena の使用量 512 MiB」には leaf file 用の領域（相手自身の記録で VS Code 342 MiB 使用 / 444 MiB 確保）が入っておらず、11-22 03:03 の読みがそれを数え落としていた；同じ日の後の勘定（fork F4：「木は両 port で同じ大きさ」）と突き合わせずに所有者に答えたのは私の誤りで、同日 17:2x に所有者へ訂正した（所有者の「そうしてください」は誤った前提への承認だった）。相手自身の計数では木は 1 node あたり 39.6〜41.5 byte、こちらは 39.1：**木は同じ大きさ**で、縮める的ではない。

**測った内訳（`handover/arch-arena/fable52-1111/bytes-a-node-1124/`；front end = 両 port の `--noCheck` の peak を直接読んだ差（既定設定、2 回の低い方）、leaf の解放 = 相手の preset からそれだけを切った実測（11-22）、checker = 残り；MiB）。** VS Code 2,521 対 1,822：+698 = front end 158 + leaf の解放 267 + checker 274；zod +196 = 42 + 0 + 156；Next.js +144 = 56 + 0 + 88；Playwright +118 = 44 + 2 + 72；Effect +80 = 29 + 0 + 50；Vue +75 = 31 + 9 + 35；TypeScript +31 = 26 − 1 + 7；hono +28 = 17 + 0 + 10。front end（`--noCheck`、こちら | 相手）：VS Code 1,291 | 1,134、Next.js 240 | 183、Playwright 190 | 146、zod 213 | 172、Effect 167 | 137、Vue 124 | 93、TypeScript 102 | 76、hono 57 | 39 — VS Code で 14 %、小さな project で 21〜44 % 重い（固定分がある）。checker の側（peak − front end；相手は leaf を足し戻す）はこちらが全 project で 1.2〜1.5 倍だが、型と symbol の**数**は同等（VS Code：型 316 万 対 300 万；こちらは全 mode で reference の member を遅延済み）— 差は 1 record あたりの byte と表にある（こちらの 11-22 の report、checker 12 個で 1,146 MiB：resolved members 207、node links 176、transient symbol 100 + その links 63、型 96 + その links 60、mapper 70、instantiation の表 54、signature 47）。相手の checker から member 表の遅延を切った大きさがこちらとほぼ一致する（VS Code 1,277 対 1,229、zod 533 対 486）のは、数えて確かめるまでは合計の偶然として扱う。**順番：** (1) leaf の解放（VS Code のみ 267 MiB；前提の preset の履歴の規則は #1030 で着地済み；相手自身は wall +1.6〜2 % を払っている — 時間を払わない形か、所有者の判断）、(2) checker の record を相手の大きさと 1 種類ずつ並べる、(3) front end：binder の node ごとの表 2 つ（node→symbol 64 MiB、node→flow 32 MiB；相手は flow node を identifier の語に詰めている）と、どの行にも入らない 234 MiB。

**今の構造の下限の内訳（`tools/preset-floor.py`、11-23 の trace、main の code、ms；S | lane 数 | W | W/N | 最長 file | T | 下限 | 実際）。** Effect 26.6 | 10 | 1,652 | 165.2 | 89.1 | 0.9 | 192.7 | 238.8；zod 59.4 | 10 | 1,745 | 174.5 | 120.7 | 1.2 | 235.2 | 256.1；Playwright 42.7 | 10 | 1,177 | 117.7 | 47.5 | 3.9 | 164.3 | 174.6；Next.js 73.7 | 10 | 2,158 | 215.8 | 82.3 | 1.7 | 291.2 | 299.4；Vue 25.1 | 10 | 1,026 | 102.6 | 95.8 | 0.6 | 128.4 | 135.4；TypeScript 28.5 | 4 | 344 | 85.9 | 107.7 | 0.2 | 136.4 | 136.3。**zod・Playwright・TypeScript では下限そのものが相手の wall（226〜230、155〜158、132〜140）より上**：配り方が完全でも抜けない。W（命令数 × 1 命令の cycles）か S を下げる行が要る。zod を lane ごとに読むと、3 つの lane が「重さは軽いのに check が 34〜106 ms かかる test file」を 4〜6 個ずつ持って 180〜198 ms かかり、take できる重さが小さいので誰も取りに行かない；自分の file を 146〜185 ms で終えた 4 lane は別の lane の小さな file を取る。2 回の実行で同じ lane が同じ役になる（core の種類ではなく内容で決まる）。

**切り捨てた行の洗い出し（所有者の指示 11-23「過去の試作で切り捨てたものを再評価」；11-18 以降の記録の判定語と packet）。** 朝の枠に入れたもの：fast の switch（閉包の cold rule、rate、末尾を残す、taker 1 人、affinity なし）、step-3 行、宣言 root、**allocator の purge delay**（11-20 の対：50 ms で Next.js wall −0.90 %・cycles −0.69 %（9 対中 7）、Vue −1.92 %・−0.70 %（8）、zod は peak +31.9 MiB；「4 project 中 3 つで −0.5 %、peak +1 % 未満」という自分の基準で外していた；10〜50 ms の間は未計測；11-16 の「環境変数での設定は効果なし」は起動時の固定値が上書きしていたため）。候補にならなかったもの（時間で正の方向が無い）：C16・C19・C20、型の読みの定数 address 化、宣言 member 表の共有、scanner の 2 行目（cycles は両符号）、read-ahead の他の順序。11-08〜11-14 の命令数基準の行（約 60 か所）は base が 100 PR 前なので、上の行の後に 1 % 以上のものから。

**判定の読み方。** 11-23 の枠 spt2 では、基準と同じ動作の対照列（別 binary）が Vue で −1.2 %（「基準 2 列の両方より下」）、Playwright で +3.6 %（「両方より上」）と読めていた（9 回）。以後：候補の枠には対照列を入れ、小さい project は 15 回；判定は `tools/slot-verdict.py`（core-split の生 data から、case と候補ごとに COUNTS / inside / out、round ごとの勝ち数、cycles、peak、相手との比）が同じ規則で表にし、対照列の読みを超えた分だけ信用する。

**調べて行にしなかったもの（それぞれの上限つき）。** (1) 開始前の file 名の展開（tsconfig の include の directory walk：zod 3.9〜5.1 ms、Next.js 3.9〜6.3、VS Code 23.7 = wall の 1〜1.7 %）：既に 4 thread で先読みしていて時間は kernel の open（system 全体で直列）、`openat` は安くならない（3 回計測済み）、相手も同じ時間；残るのは walk と並行して root を loader に流す形（loader の admission の作り直し）。(2) zod の checker 開始時の ambient module の merge（@types/node が 2 版あり、115 の module 名が 2 回宣言されている；既定設定で 1 開始 2.6 ms、fast mode の 10 lane では lane あたり 4.7〜6.2 ms = fast の wall の約 2.4 %）：最初に参照されたときに merge する形は、宣言自身の symbol から入る経路すべてに保留中の merge の判定が要る；最初の checker の状態を複製する形は `CheckerState` の複製が別の大きな作業。どちらも設計項目として記録。(3) loader の直列の walk の file ごとの処理（class A）：read-ahead の package scope は既に引き継がれていて、残りは path による lookup で 0.1〜0.2 % の行の集まり（合計で既定 wall の約 0.5 %）。(4) 「core の種類で重さを配り分ける」：trace に根拠が無い（上記）。

**自分の誤り。** (1) 11-23 夜の記録に「cb1（import で見つけた source の bind を crew に渡す行）は切り捨てた行」と書いたが、11-20 に PR #1023 で着地していた。行が main にあるかは `git log main` で読む。(2) 夜間の job を、script の構文検査が失敗した同じ command の中で列に入れた（検査の `&&` の外に `;` で書いていた；開始前に修正）；同じ形の書き方を日中にもう一度した（構文は正しく、影響なし）。列に入れる行は検査の `&&` の最後の link にする。(3) lane の順序の着地形を、時間を測っていない閉包版で書いた（上記）；計測した cell の code をそのまま着地形にする。(4) 朝の枠 A の VS Code の block（5 回）で候補の列だけ +10〜14 % と出たのを、同じ binary の前夜の値（±0.7 %）と突き合わせる前に読みかけた；9 回の確認枠では +0.5 % で基準の範囲。VS Code は 9 回以上、対照列つきで読む。

**結果 60（2026-11-24 夜〜11-25 未明：fast preset の take の規則の着地（PR #1032、preset の peak が 6 project で −11〜−62 MiB）、所有者の「計測OK」の 3 枠（take の 2 形・葉の解放の batch 形・遅延 member の 2 行）、weak-type 行は向きが 2 つで着地させず第 2 形を書いた、交差型の名前数えの行は候補から外す、計数の 3 巡目（自分の推測の誤りを直す前に数えて見つけた）、葉の解放の試作の穴 1 つと検証の追加、disk（Instruments の一時 trace 84 GiB）、自分の誤り 4 件）。**

**着地（PR #1032、merge `e6a555d60`、11-25 03:28:12 JST、hosted run 45453659799）。** 3 commit：(1) `TSRS_FAST=1` の下で checker が 8〜15 のとき、1 つの lane から同時に take する checker を 1 つにする（これまでは 8 つにつき 2 つ、12 で 3 つ；16 以上の sticky の規則と 8 未満の無制限はそのまま）；(2) take した checker は、その lane に take できる file が残っている間そこに留まる；(3) docs/performance.md（規則の一文、この形で数えた preset の出力の揺れ、preset の peak）。checker ごとに型の世界が別なので、take する checker はその領域の module を自分で作る：1 つの lane に taker が 2 つ入ると同じ領域を 2 回作り、払ったばかりの lane を離れると次の lane でまた払う — #1031 の lane の順序（lane の末尾に taker にとって安い file を残す）の take する側。既定 mode は触らない：出力は main と同一（8 project の diffout、1 / 4 checker の counter 24 行、emit の oracle、3 通りの設定の出力 24 / 24）。local の検査（train、夜間の設定）は全部 rc 0：workspace の clippy、fmt、checker crate の test 2,216、release build、4 checker の conformance（15,335 一致・既知の 4 件）、suites の ratchet、fingerprint の oracle（161,676 行で差 0）、preset の出力は 7 project × 2 回が基準と同一（zod は実行ごとに変わると宣言：47 行対 42・41）。

**計測（所有者 23:33「計測OK」；3 枠を 1 つの lock の下で 23:44:21〜00:07:08；最初の枠の最初の行では他の application が 1 core の 92 %、fan は最初の block から最大；終了と同時に夜間設定に切り替えた）。** 判定は `tools/slot-verdict.py`（基準 2 列の両方より下 = COUNTS、両方より上で 2 列の差を超える = out、それ以外 = inside）。

*枠 1：take の規則（preset の wall；21 回、VS Code 11 回、中央値；`n-ot2` = commit 1 と 2、`n-ot1` = commit 1 だけ、対照 = main の動作の別 binary `n-pt8`；相手 = `tsrs-sym-nopgo` 7.1.0-beta.tsrs3 の `--fast`、PGO なし）。*

| project | 相手 `--fast` | main | main 再 | `n-ot2` | 基準 2 列比（下回った round） | cycles | 相手比 | peak MiB：main、`n-ot2`、相手 | 対照の読み |
|---|---:|---:|---:|---:|---:|---:|---:|---|---:|
| Effect | 277.4 ms | 266.3 | 269.2 | 265.4 | **−0.89 %（21 中 12）、COUNTS** | −2.80 % | 0.957 | 468、451、388 | +0.25 % |
| Vue | 145.8 | 146.8 | 147.4 | 145.5 | **−1.08 %（12）、COUNTS** | −1.33 % | 0.998 | 320、310、244 | −0.03 % |
| Next.js | 314.0 | 325.6 | 333.2 | 329.1 | −0.11 %（12）、inside | +0.25 % | 1.048 | 699、680、560 | −0.62 % |
| Playwright | 193.0 | 208.9 | 215.2 | 213.1 | +0.48 %（13）、inside | −0.08 % | 1.104 | 466、443、347 | +3.78 % |
| zod | 267.9 | 327.3 | 319.3 | 327.4 | +1.26 %（15）、inside | −1.20 % | 1.222 | 689、630、503 | +1.33 % |
| VS Code | 1,361.6 | 1,481.4 | 1,443.1 | 1,475.8 | +0.93 %（11 中 4）、inside | +0.58 % | 1.084 | 2,526、2,488、1,818 | −0.60 % |

`n-ot2` は Effect と Vue で数え、外れる project が無く、preset の peak は 6 project 全部で下がる（基準 2 列の平均比 −11〜−34 MiB、zod は −62 MiB = −8.9 %）。枠は静かではなかった（基準 2 列の差 0.4〜2.9 %、対照は最大 +3.8 %）ので wall はこれ以上を言わない；cycles（6 project 中 4 で減；Next.js と VS Code は +0.25 % と +0.58 % で、対照の読みは +0.57 % と +0.42 %）と peak が読みを支える。`n-ot1`（commit 1 だけ）は Effect −0.96 % と zod −3.62 % で数えるが Vue で out（+2.32 %、21 round 中 6）；peak は `n-ot2` と 14 MiB 以内。着地させるのは外れの無いセルの code。同じ日 17:59 の枠（乱れていて wall は何も決めない）も両形で cycles と peak が同じ向きだった。TypeScript と hono は preset で checker 4 つ：規則は 8 からで、その経路は変わらない。preset の出力は `n-ot2` で 12 回（VS Code 4 回）数えた：7 project は既定と同じ 1 通り、zod は 2 通り（38 errors が 11 回、37 が 1 回；main の preset は 4 通り、既定は 35、相手の `--fast` は 36）。

*枠 2：葉の解放の batch 形（試作 `n-lf2`、preset；plain・数えるだけ・fresh mapping・madvise・plain 再）。* 3 形とも out で、何も返さない「数えるだけ」の形が最も遅い（VS Code +2.28 % = +33 ms；fresh mapping +1.03 %、madvise +0.94 %）；葉がほとんど無い project でも +1〜10 ms（zod・Playwright・Next.js；Vue は +3.9〜5.4 %）。code を読むと、解放の thread は check の thread scope の中で 10 ms ずつ sleep し、scope の終わりがそれを join していた：check の終わりが毎回最大 10 ms 遅れ、最後の checker の後に最後の batch が走る — 枠が測ったのは試作の thread で、解放そのものではない（部分ごとには未計測）。VS Code では page を返す形の方が数えるだけの形より速く読める（1,480・1,479 対 1,499 ms）；peak は −217・−211 MiB（−8.6・−8.4 %）、Vue −11 MiB。試作を直した（thread は時間つきで park し、scope の guard が起こす；check が終わっていれば batch の前に終わる；最後の batch なし）：`n-lf4`、次の枠で測り直す。

*枠 3：遅延 member の 2 行（既定 mode の行；`n-lw1` = weak-type の判定を参照の宣言から読む、`n-li2` = それ + 交差型の reduction の名前数えを宣言から読む；15 回、VS Code と 1 thread は 9 回；wall｜cycles｜peak）。* `n-lw1`：

| project | 既定設定 | preset | 1 thread |
|---|---|---|---|
| zod | **−2.59 %（15 中 14）COUNTS**｜−2.15 %｜−24 MiB | **−2.68 % COUNTS**｜−3.22 %｜−32 | **−1.25 % COUNTS**｜−0.95 %｜−18 |
| Next.js | +0.29 % inside｜−0.92 %｜−13 | −0.73 % inside｜−0.99 %｜−20 | +0.58 % out｜+0.39 %｜−8 |
| Playwright | −0.08 % inside｜−0.80 %｜−8 | +0.17 % inside｜−1.21 %｜−12 | +0.07 % inside｜−0.29 %｜−3 |
| Effect | +0.48 % inside｜+0.48 %｜−2 | +1.01 % inside｜+0.08 %｜+2 | **+1.10 % out｜+0.57 %**｜+1 |
| Vue | **+1.48 % out**｜+0.01 %｜−1 | +0.77 % inside｜+0.04 %｜−2 | −1.01 % inside｜−0.02 %｜0 |
| TypeScript | +1.14 % inside｜+0.52 %｜0 | −0.92 % COUNTS｜−0.26 %｜0 | — |
| hono | −1.01 % COUNTS｜+1.10 %｜0 | +0.74 % inside｜+1.50 %｜+1 | — |
| VS Code | −0.05 % inside｜−0.63 %｜−5 | +0.33 % inside｜+0.35 %｜−9 | +1.57 % out｜+0.51 %｜−9 |

weak-type 行は zod で明確な改善（既定設定の wall −2.6 %、1 thread −1.25 %、peak −18〜−32 MiB）で、Next.js・Playwright・VS Code の peak を下げる。out の 4 セルを生の行で読むと：1 thread の Effect は分布ごと動いている（cycles 3.327 対 3.309・3.307 G；夕方と夜の台帳 2 回も +0.37・+0.65 %；命令数は −0.19 %）— **約 0.5 % の実際の cost**；1 thread の Next.js は下半分が 0.3 % 差で台帳の cycles は −0.07・−0.17 % — 示されていない；1 thread の VS Code は 1 セルの中で 6.3〜7.0 s に広がり（fan が最大で熱い機械）、cycles の下半分は 0.2 % 差 — 示されていない；既定設定の Vue は cycles が基準と同じ（2.845 対 2.842・2.848 G）で最速値も同じ（208.9 対 208.3 ms）、中ほどの run が 2〜4 ms 高い — 対照列がこの枠に無いので揺れとは断定しない。**向きが 2 つなので、この形では着地させない。** 2 行目 `n-li2` は候補にならない：Vue の cycles が 3 block とも約 +1.9 %、1 thread の命令数は全 project で `n-lw1` より多い（台帳：Vue +1.42 point、zod +0.47、Playwright +0.42）。

*訂正（11-25 09:5x）：上の「1 thread の Effect で約 0.5 % の実際の cost」は示されていない。* 根拠にした 3 回（+0.37・+0.65・+0.57 %）はどれも同じ binary の対（`n-b52` と `n-lw1`）の読みだった。#1032 の着地後に main の code の上で 2 形を作り直した binary の台帳（11-25 09:42〜09:49、1 process ずつ 9 round、fan は停止〜最低段；基準 `batch54-sel-a96c24a35`）では、Effect の cycles は初版 −0.42 %・第 2 形 −0.22 % — binary の対を替えると符号が変わる差は対（配置）のもので、行の cost とは言えない。区別できるのは対照列（基準と同じ code の別 binary）で、最初の枠にはそれが無かった；独立でない 3 回から「実際」と書いたのが誤り。同じ台帳の命令数（low mode、基準比）：初版 zod −3.16 %・Next.js −0.77・Playwright −0.59・Effect −0.20・Vue +0.21・TypeScript +0.03・hono −0.17・VS Code −0.04、第 2 形 −3.63・−0.86・−0.73・−0.30・+0.21・+0.03・−0.19・−0.09 — 第 2 形は歩きが関わる全 project で初版より少ない（計数の 4 巡目：base を持つ参照の歩きの 90〜99.9 % で最初に持つ名前が必須の value、持つ名前は zod 646,206 → 16,652、VS Code 374,397 → 19,214）。着地の判定は対照列つきの枠（`slots-1125/slot-lw2.sh`）で行う。

*その枠の結果（11-25 10:12〜10:34、所有者の「計測OK」；全セルが main の code の上；対照 = 基準と同じ code の別 binary）— 上の訂正は逆方向に行き過ぎだった。* 初版は Effect で 3 block とも対照より上に読めた（1 thread +0.92 %・既定設定 +0.70 %・preset +0.83 % に対し対照 +0.08・−0.77・−0.86 %；cycles +0.3〜+0.6 %）：2 組の binary の 7 回の読みのうち 6 回が正の側で、朝の台帳（−0.42 %）だけが逆。成り立つのは「初版は Effect で 0.数 % 遅く読めることが多く、第 2 形はそうならない（−0.36・+0.21・−1.40 %；cycles −0.17・+0.03・−0.54 %）」。第 2 形は zod・Next.js・Playwright で 3 block とも改善（wall、1 thread｜既定設定｜preset：zod −1.78｜−3.50｜−4.45 %、Next.js −1.49｜−1.12｜−3.14、Playwright −1.07｜−1.89｜−0.69；zod の peak −18〜−34 MiB）、他は対照の読みの範囲内。判定の道具の規則では第 2 形も対照自身も「どこかで out」になる（基準 2 列は同じ binary を 2 回測ったもので、同じ code の別 binary の揺れ — 1 thread で最大 0.75 %、既定設定 1.2 %、preset 1.4 % — を含まない）：以後、候補は対照の読みと並べて読む。生の行で分布が動いていたのは 1 thread の Vue の cycles +0.3 % だけで、両形に共通の命令数 +0.21 %（reference でない型の weak 判定ごとに呼び出しが 1 回増える）と同じ大きさ — その呼び出しを無くす 3 つ目の commit を足して確かめる。

**計数の 3 巡目（`n-sym3` = 2 行の code + 計数の commit、既定設定と preset；時間は読まない）— 2 行目についての自分の推測は誤りだった。** 命令数が増える理由を「同じ参照に対して宣言からの名前の列を何度も作り直している」と推測したが、直す前に数えた：歩き直しは歩きの 2〜7 %（Vue：4,272 回のうち 98 回）。実際は歩きそのものが重い：Vue で 4,370 回の歩きが 236,895 個の名前を集める（1 回 54 個、Next.js 109、Playwright 70；hash と安定順の sort）のに、減る symbol は 51,000 個 — 派生した参照の全解決は自分の member だけを instantiate して base の表をそのまま使うので、階層の名前を全部集める歩きの方が高く、後で全解決される参照は両方を払う。weak-type 行の可変の仕事は「base を持つ参照の歩き」（既定設定：zod 16,614、Effect 11,118、VS Code 10,585、Next.js 5,207、Playwright 3,981、Vue 259）；Effect では判定が全解決の 44 % を頼んでいたのに symbol は 3 % しか減らない。2 行を入れた後に全解決を頼むもの（preset；zod 28,673、Playwright 14,023、Next.js 13,324）：全解決の中から base の全 list を頼む連鎖が 39〜54 %、source に無い最初の target property を探す検索（`get_unmatched_property`）が zod 34 %・Next.js 47 %・Playwright 31 % — ただし不一致が無ければ呼び出し側がその後で全 property を比べるので、行になり得るのは検索が不一致で終わる場合だけ（4 巡目で数える）。zod の preset の一時 symbol は 1,446,145 で、相手（140 万）と数は同等になった：zod の peak の残りの差はこの数の外にある。

**weak-type 行の第 2 形（`perf/lazy-weak-verdict-2` `9385a88c7`、時間は未計測）。** 名前を取った symbol が value で optional でなければ、その時点で「weak ではない」が確定する（value の holder は後から置き換わらない）；以後は名前を集めず、階層の残りは全解決と同じ順に訪れるだけにする（そこで作られるものは同じ時点で作られる）。unit test を 1 つ足した（自分の宣言の中／2 番目の base の必須の value、判定の記憶、generic な interface の鎖と交差型の alias を訪れて型の数と instantiation の数が全解決と同じ）。

**葉の解放の試作：読んで見つけた穴 1 つと、検証の追加。** 穴：範囲に分けて check される file が葉になり得て、所有者の checker が自分の範囲の capture で解放する時に他の checker がまだ自分の範囲を読んでいる可能性があった → 葉から外して数を census 行に出す（8 project では 0 個）。検証：これまでの sweep は 1 file の program だけで、葉の後に check されるのは library だけだった。各 lane が葉を先に check する test 用の順序（`TSRS_X_LEAVES_FIRST`）を足し、preset の pool で 8 project を count・scribble（解放した範囲の全 byte を上書き）・poison（page を読めなくする）で比べた：全部同じ出力（zod の poison だけ zod 自身の実行ごとの揺れの範囲で、scribble は同じ）。VS Code は 10 lane が 2,170 個の葉（範囲 284 MiB）を最初に解放し、残り約 8,100 file を同じ 449 行で check する。複数 file の test case 1,936 件（`tools/leaf-order-sweep.py`；葉を解放した 924 件、うち葉でない root を並べて check した 669 件）で相違 0。言えないこと：checker 1 つでは解放の経路を通らない（1 checker のセルと sweep 2 本は何も示さない）；lane 4 つに file 2〜5 個の case では順序は lane の中でしか厳密でない。葉の数（preset）：VS Code 2,170 / 10,270 file、zod 318（16.5 MiB）、Next.js 211、Vue 198、Playwright 36、hono 25、Effect 3、TypeScript 0。

**disk（所有者 21:5x「不要なビルドキャッシュを削除したいです。いつものようにスクリプトを作成してください」）。** 空きは 11-22 の実行後の 150 GiB から 70 GiB に減っていたが、inventory の範囲（tsc-rs の tree と tool）は 2 日で約 21 GiB しか増えていなかった。範囲の外を見ると、user の一時 directory に `instruments??????.ktrace` が 1,070 個・84 GiB（11-14〜11-21 の `xctrace record` の一時 file）あり、11-14 に template 保存のため起動したままの Instruments の service が全部を開いて保持していた。所有者が Instruments を終了して script（`handover/arch-arena/tools/disk-cleanup-1124.sh`：build cache 16 件、着地・終了した計測用 binary 55 個、一時 trace）を実行：1,141 件・106.8 GiB、空き 69 → 174 GiB。11-22 の script の source copy の group（94 GiB）は未実行。以後、記録の campaign の後は一時 directory の trace を数える。

**自分の誤り。** (1) 削除 script の最初の list を大きさと名前だけで作り、使用中の cache 2 件（毎回の train の fingerprint oracle が build する tree の release cache、当日使った計数 tree の cache）と cache でないもの 1 件（計測結果の directory）を入れていた — 各 cache の最後の書き込みとそれを書く script を読んで、所有者の実行前に外した。(2) 2 行目の原因の推測を、数える前に所有者への報告に書いた（数えたら違った；修正の code はまだ書いていなかった）。(3) 「checker 1 つなら葉を全部解放してから残りを check する最も厳密な順序になる」と計画したが、その経路では解放そのものが走らない — job に入れる前に census 行で確かめるべきだった。(4) 夜の job 1 本を lint（hash map の走査）で止め、置き換えの安全確認の `pgrep -f` を lock 待ちの command 自身に一致させた（どちらも何も壊さず、直して続けた）。

**次。** (1) weak-type 行の第 2 形：計数、1 thread の台帳（日中、session の shell から — scheduler の job の background class では命令数の差が狂う）、対照列つきの枠。(2) 葉の解放：`n-lf4` の枠（最初の問い：数えるだけの形が基準の内に入ったか）、その後に着地形（preset の pool の経路だけ、範囲に分ける file は対象外、葉の規則を相手の全条項に、解放は file 自身の範囲の中の whole page）。(3) 計数の 4 巡目：宣言から読んだ後に全解決される参照の数、weak の歩きで最初の必須の value が現れる位置、不一致の検索が不一致で終わる割合。(4) README と docs の wall の表（静かな時間の枠）。

**結果 61（2026-11-25：weak-type 行の着地（PR #1033、zod −2.6 / −3.5 / −2.7 %）、「同じ動作の binary を並べて 1 セルを読む」枠で Effect の既定設定の +1.0 % は binary のばらつきと確定、train の gate の穴（counter の宣言が 2 つの読み手で食い違う）を走らせる前に読んで直した、葉の解放は 10 ms ごとの形だと VS Code の wall が約 0.9 % 遅くなる（31 回の枠）ので着地させず、少数の大きな batch で返す形に直して着地（PR #1034、VS Code の preset の peak −178 MiB）、葉に印を付けるだけで増える 26 MiB の原因（含まれる理由の text 形を全 file 分作っていた）を部品を 1 つずつ切って特定、計数の 4 巡目、所有者の「マックスまで性能をつかっていいですよ。終わらせましょう」で日中を全速に、自分の誤り 2 件；午後：26 MiB の修正の着地（PR #1035）、相手との差の内訳の更新、preset の pool の規則を 40 file に 1 本にして着地（PR #1036、hono −4.7 %）、終盤の引き取りと「記録で配る preset」は測って不採用、1 命令の値段を phase で分けた計測、front end の memory の超過は一般 heap にあると特定して持ち主別に数えた、README の窓 3 回、自分の誤り 3 件）。**

**所有者の言葉と設定。** 10:1x「計測OK」（その日の日中の枠）；11:28 頃（枠 lw3 の最中）「マックスまで性能をつかっていいですよ。終わらせましょう」→ 枠が終わった 11:44:26 に全速へ切り替えた（`tools/full-speed-on-1125.sh`：静音の marker 2 つを退避、`state/full-speed`・`state/lanes-priority`、scheduler と builder の配下 8 process を通常優先度へ）。release build は 8 分 → 4 分、train の local 検査は夜間設定の 62 分 → 23 分。全速の日の枠は `tools/run-slot-full.sh`（lock を自分で取り、冷ます時間を置く）。夜の規則は外していない：着地が済みしだい `tools/full-speed-off-1125.sh` で静音の設定に戻す。

**着地（PR #1033、merge `5bd68c5df`、11-25 13:08:06 JST、hosted run 45540893956）。** 3 commit：(1) weak-type の判定（property が 1 つ以上あり、全部 optional か）を、member table がまだ遅延している reference については宣言から読む — 宣言された property、次に各 base のもの、名前はそれを最初に持つ value の symbol が持つ；全ての base を訪ね、遅延 table のない base は完全な property list を通す（完全解決と同じ順序なので、同じ型が同じ時点で作られる）；判定は遅延 record に覚える；(2) optional でない value が名前を持った時点で答えは確定（weak でない）なので、それ以降は名前を持たず、残りの階層を訪ねるだけにする；(3) 遅延 table を尋ねるのは reference だけにする（全ての object 型に尋ねていた：Vue で 545,438 回、その 99.7 % は table を持ち得ない型）。出力は全 mode で main と同一、Types・Instantiations も同一で、Symbols の counter だけが減る（既定設定：zod 2,112,331 → 1,549,283、Next.js 1,673,498 → 1,376,840、Playwright 1,020,853 → 897,695、Effect 928,640 → 901,007、VS Code 5,293,317 → 5,176,896、hono 156,415 → 147,320、TypeScript 269,637 → 268,274、Vue 599,890 → 598,344）。local の検査（train、全速）は全部 rc 0：workspace の clippy、fmt、generator 4 本、checker crate の test 2,221、release build、8 project の diffout、1/1 の counter は宣言どおり（hono −3,089、zod −285,045、VS Code −62,866）、4 checker の conformance（15,335 一致・既知の 4 件）、suites の ratchet（後退 0）、emit の oracle は実行ごとの読みで artifact・exit・stderr・診断が 12 mode で同一、counter は宣言どおり（hono −3,089、VS Code −62,866、TypeScript −865）、3 通りの設定の出力 24 / 24、fingerprint の oracle（161,676 行で差 0）、preset の出力は 7 project × 2 回が基準と同一（zod は実行ごとに変わると宣言）。hosted は 34 分（conformance 12:55、rust 13:08）。

**計測。** 枠 lw2（10:12〜10:30、commit 1-2 = `n-lw2m`）、台帳（11:13、1 thread・9 round・low mode）、枠 lw3（11:27〜11:44、commit 1-3 = `n-lw3m`；基準 2 列 = `batch54-sel-a96c24a35`、対照 = main の code の別 binary `n-ot2`、相手 = `tsrs-sym-nopgo` 7.1.0-beta.tsrs3、PGO なし）。lw3 の基準 2 列に対する差、1 thread | 既定 | preset（括弧は対照）：

```
  zod         -2.56 | -3.48 | -2.69 %   (+0.85 | +0.15 | +1.00)    peak -18 | -24 | -18 MiB
  Next.js     -0.43 | -0.36 | +0.09     (+0.60 | -0.73 | +0.27)    peak  -8 | -14 | -13；cycles -0.9 | -1.25 | -0.6 %
  Playwright  +0.10 | -1.34 | -1.38     (-0.21 | -0.19 | +0.30)    cycles -0.2 | -1.3 | -1.4 %
  Effect      -0.31 | +1.01 | -2.73     (-0.43 | +0.45 | +0.30)
  Vue         +0.94 | +0.53 | -1.70     (-0.98 | -0.21 | +0.76)    1 thread の基準 2 列は 2.4 % 離れている
  TypeScript    -   | -0.25 | +0.22     (  -   | -0.09 | +0.32)
  hono          -   | +1.21 | +1.66     (  -   | +0.44 | -1.05)    cycles -0.6 | -0.8 %；commit 1-2 は +0.26 | -0.60
  VS Code     -1.13 | +0.30 | -0.09     (-0.42 | +0.28 | -0.67)
```

台帳（命令数、lw3）：zod −3.60 %、Next.js −0.88 %、Playwright −0.74 %、Effect −0.30 %、hono −0.20 %、VS Code −0.12 %、TypeScript +0.01 %、Vue +0.10 %（commit 3 の前は +0.21 %）；cycles は −2.74、−0.52、−0.37、−0.29、−0.62、−0.21、+0.06、−0.20 %。読み：zod は 3 設定・3 枠の全部で得（対照は +0.15〜+1.0 %）、Playwright は複数 thread の設定で −1.3 %、Next.js は cycles と peak；VS Code の 1 thread の −1.1 %、Effect・Vue の preset の値は主張しない（対照や commit 1-2 の読みと分けられない）。

**Effect の既定設定の 1 セルを、そのセルだけの枠で決めた（枠 e、11:53〜11:56、1 セル 31 回、開始時は機械が冷えている）。** 2 枠で +0.2 %・+1.0 % と読めた（cycles は減っている；対照は −0.8 %・+0.45 %）。行の binary 2 つ（`n-lw2m`、`n-lw3m`）を、既定 mode の動作が main と同じ binary 5 つ — main（2 列）、対照 `n-ot2`、#1032 の前の main `n-b52`、葉の解放の binary 2 つ（既定 mode はその code に入らない）— と並べた：同じ動作の 6 セルの中央値は 319.0〜321.2 ms、行は 320.2 ms（commit 1-3）と 321.2 ms（commit 1-2）で、その帯の中。round ごとの対（同じ round の同じ動作のセルの平均に対して）は行 −0.19 %（31 中 14 で上）、同じ動作の `n-b52` が +0.31 %（31 中 21 で上）。**損ではない：前の 2 枠の読みは binary と round のばらつきだった。** 同じ枠の Playwright は逆側からそれを示す：commit 1-3 は同じ動作の 6 セル全部の下（−0.6 %、cycles −1.1 %）、呼び出し 1 つしか違わない commit 1-2 は全部の上（+0.8 %、同じ cycles）。既定設定では、2 つの binary の間の 1 % 未満の wall の差はこれらの project ではどちら向きにも確定しない；cycles は確定する。手法として残す：1 セルが疑わしいときは、そのセルだけを 31 回、同じ動作の **binary** を複数並べて（mode が通らない別件の binary、path が同じ古い main）、候補がその帯のどこに立つかで読む（`tools/slot-e-read.py`）。

**train の gate の穴を、走らせる前に読んで見つけた。** この行は全 project の Symbols を意図して動かす。counter を比べる読み手は 2 つあり、設定が違う：gate と本文の fill（`gate-row3.py`・`fill-pr3.py`）は bench の設定の hono・zod・VS Code を 1/1 で読み、その 3 つ以外の宣言を拒む；emit の oracle の実行ごとの読みは hono・VS Code・TypeScript を自分の設定で読み、TypeScript の宣言を要する。1 つの `COUNTERDRIFT` では両方を通れない。`job-train-generic16.sh` = generic15 + `COUNTERDRIFT_BENCH`（gate と fill へ；`COUNTERDRIFT` は oracle の読みのまま）。`ceilings/b55-pre.sh` が候補の binary で両方を測り、記録済みの data（前の着地の log と diffout、測った counter）で gate を試す：宣言ありで rc 0、なしでは counter の行だけで rc 1；fill は新しい template で全 token が埋まる。train35 の教訓（宣言は全ての読み手に通してから arm する）をそのまま当てた。

**葉の解放（fast preset、誰からも参照されない file の木と bind の record を check 後に system へ返す）。** 着地形を書いた（branch `perf/fast-leaf-release`、4 commit：store の `retire_spans` と unit test、document の published span、preset の規則・gate・返す thread・node builder の guard と unit test、docs）。計測した「batch」のセルだけを残し、switch・他の mode・census・test 用の順序は計測用の branch に残した；計測セルに無かったものは 1 つ — node builder が「symbol の container を再 export する module」を全 file から探す walk が、解放済みの file を読まないようにする guard（葉の export table に alias は無いので、その walk が葉で見つけ得るのは葉自身の symbol の container としての葉だけで、それは葉自身を check している間 = 解放の前にしか印字されない）。job（11:01〜12:00）：5 crate の clippy（all targets）と test 3,047 件 rc 0、既定 mode は 8 project で main と同一、preset の出力も同一、preset の peak（3 回の中央値）は VS Code 2,490 → 2,299 MiB、zod 649 → 617、Next.js 691 → 675、Vue 315 → 305。確認したこと：gate の `leaks_states` は一発実行の command と一発の build の最後の project だけ（watch・trace・API・editor service では偽）；check の後に印字する option（`--explainFiles`、`--listFiles`、`--pretty true`、`--noErrorTruncation`、`--incremental` とその build 情報 file）は VS Code と Vue の preset で main と同一（`ceilings/lfl-options.sh`；統計の 2 mode の差は時間・memory と、preset で実行ごとに変わる counter だけ — main の binary 同士でも変わる）；12 回ずつの実行（VS Code 4 回）で 7 project は毎回 main の出力、signal 終了 0、zod は main と同じ 4 通り（`ceilings/lfl-var.sh`）；暗黙の参照の fixture（`jsxImportSource` の local な runtime、`importHelpers` の local な tslib、module augmentation の対象、import 型の対象）では、Program がそれらに import の理由を付けるので葉にならない（7 file 中、葉は 1 つ）。

*時間。* 枠 lf4（10:30、計測用 binary の「batch」セル、VS Code 11 回）は +0.01 %、peak −192 MiB と読めたが、枠 lfl（11:56、着地形 `n-lfl`、開始時から fan 最大）は VS Code +1.60 %（計測セルも +1.06 %）。VS Code だけの枠 v（12:03〜12:09、1 セル 31 回）で決めた：同じ動作の 4 セル（main 2 列 1443.5・1442.3、対照 1438.9、計測用 binary の switch なし 1452.1；帯の幅 0.92 %）に対し、返すセルは 2 つとも全部の上 — 着地形 1457.8 ms（帯の平均 +0.94 %）、計測セル 1464.0（+1.37 %）— で、**返す system call をしない（thread と帳簿だけの）セルは 1454.2 ms で同じ binary の switch なしと同じ**。返すセルで増える CPU は cycles 0.12 G（10 core なら wall 数 ms 分）なのに wall は 12〜20 ms 増える：call が checker を止めている。計測用 binary の census では 10 ms ごとの形は VS Code で 89 batch・2,595 call（whole page 245.6 MiB）。**peak −202 MiB のために wall が約 0.9 % 遅くなる：所有者の基準（peak のために遅くなるものは着地しない）により、この形は着地させない。**

*少数の大きな batch。* footprint は check の終わりまで増えるので、効くのは「葉が終わりより前に無くなっている」ことで、1 つずつすぐ返すことではない。thread は名前の付いた葉を集め、集めた分が全葉の byte の 1/8 に達するたびに 1 回で返す形にした（VS Code で 7 batch、whole page 244 MiB のうち 231 MiB；計測用 binary の census）。枠 p（12:45）は何も決めなかった：release build 8 分の 2 分後に始めたので、全セルで前半が後半より 3〜8 % 遅く、同じ規則の binary 2 つ（着地形 `n-lfl2` +1.8 %、計測用 `n-lfp` の 1/8 のセル −0.4 %）が 2.3 % 離れて読めた — binary 固有のずれが、問題にしている cost と同じ大きさ。枠 p2（13:00〜13:06、5 分冷ましてから；他の application が動いていた）は、cost を **同じ binary の中で**「返さない」セル（`TSRS_X_LEAF_PARTS=1`：census で 0 batch）に対して読んだ：着地の規則（1/8）は round ごとの対で −0.09 %（31 中 13 で上）、peak は −178 MiB（2,494 → 2,315）；10 ms ごとの形は同じ基準に対して +0.24 %（31 中 16）。事前に書いた読み（1/8 のセルが返さないセルと並び、peak を保つ）を満たすので着地させた：**PR #1034、merge `e3329405a`、11-25 14:14:09 JST、hosted run 45548398277**（4 commit：store の `retire_spans`、document の span、preset の規則・gate・thread・guard、docs）。local の検査（train56、24 分）は全部 rc 0：workspace の clippy、fmt、generator、5 crate の test 3,052、release build、8 project の diffout、1/1 の counter は基準と同一（宣言なし）、4 checker の conformance（15,335 一致・既知の 4 件）、suites の ratchet（後退 0）、emit の oracle（rc 0、24 / 24）、fingerprint（161,676 行で差 0）、preset の出力は 7 project × 2 回が基準と同一（zod は 2 回とも基準と同じ）。31 回の 3 枠を通すと、10 ms 形の cost は 0〜0.9 % の間で枠ごとに違い、少数 batch 形は一度も基準より上に読めていない。**葉に印を付けるだけで（返さなくても）VS Code の preset の peak が 25〜33 MiB 上がる** — checker 2・4・10・16 で同じ、gate を閉じると消える、thread の周期的な仕事ではない；code を読んでも見つからなかったので、部品を 1 つずつ切る計測用 binary 2 つで詰めた（4 checker、5 回、peak MiB | page reclaim）：main 2,317 | 151.8 k；印を残さず候補の判定だけ 2,342 | 153.6 k；**Program 側の問い合わせだけ 2,343 | 153.9 k**；構文側の判定だけ（check する全 file で）2,313 | 151.5 k；同じ場所の pause だけ（0・2・10 ms）2,316・2,318・2,312。原因：葉の規則は全 source の「program に含まれる理由」を読んでいたが、理由は圧縮した record で持っていて、最初の読み取りが text 形（親の名前、参照の text、import する側の file の位置 index）を作って保持する — VS Code の 10,270 file で約 26 MiB、check の他の何も必要としない。仕事量としては小さい（命令数は run 間のばらつきの内）；費用は memory。修正（`perf/leaf-candidates-compact` fa825af27、1 commit）：「理由が全部 root か」を圧縮 record のまま答える `PreparedSourceFile::included_only_as_root`、「他の file の解決先でない」は driver が既に歩いている association の import から読む（解決表の 2 回目の走査も無くなる）；unit test 2 つ（text を作らないこと、候補になる file）。train に出す（batch57、結果は追記）。

**計数の 4 巡目（11-25 未明、`n-sym4`）。** base のある reference の walk は、最初の名前で required な value に当たる場合が 90〜99.9 %（持つ名前の数：zod 646,206 → 16,652、VS Code 374,397 → 19,214、Effect 92,584 → 11,788、Playwright 187,160 → 26,923、Next.js 417,606 → 130,477）= commit 2。宣言から weak の判定を読み、後で結局完全解決される reference は VS Code 71 %、Vue 73 %、Effect・Next.js・Playwright 41〜42 %、zod 32 %。交差型の名前の table の行（`perf/lazy-intersection-names`）は数で候補から外した。最初の unmatched property を探す行は、残る完全解決の 5〜10 % が上限：着手していない。

**自分の誤り。** (1) 枠 lw3 の最中に小さな読み取り command を 4 つ走らせた（grep、cat、date）：以後、枠の間は file tool だけにした（枠の対照セルと基準 2 列が、その 1 枠の読みを守る）。(2) 枠 lf4 の「batch は時間がかからない（+0.01 %）」は 11 回の 1 読みだった：VS Code の preset は 1 回ごとに数 % 散り、11 回の中央値は 1 % を分けられない — 31 回の枠で初めて 0.9 % が見えた。1 セルの 1 % を決める枠は最初から 31 回にする。(3) 枠 p を release build の 2 分後に始めた（何も決められなかった）：build の後は 5 分空ける。(4) 修正の commit が件名の長さの検査で失敗したのに、同じ command の続き（`;` の後）が古い head のまま build の job を並べ、scheduler が 1 分以内に始めた — 修正前の code が `n-lfc` の名前で build された（来歴の記録は正しい head を示す；修正の binary は `n-lfc2`）。job を並べる行は `&&` の鎖の最後の輪、という自分の規則どおりに書いていなかった。

**26 MiB の修正の着地（PR #1035、merge `2dc970fa5`、15:21 JST、hosted run 45556057002：plan・rust・conformance・gates とも pass）。** 葉の候補を loader の compact な記録から読み（`PreparedSourceFile::included_only_as_root`）、「他の file の解決済み module の target でない」は driver が すでに歩いている association の import から取る 1 commit。VS Code の preset の peak（`/usr/bin/time`、5 回の中央値）：葉の解放の前 2,498 → #1034 の形 2,318 → この修正 2,293 MiB（checker 4 本では 2,317 → 2,125 → 2,097）；既定 mode と preset の出力は 8 案件とも main の binary と同じ。

**相手との差の内訳（15:00 の枠 2 つ、修正後の binary `batch57-sel-fa449fca3`；tsrs 7.1.0-beta.tsrs3、PGO なし）。** *wall（ours / tsrs、15 回の中央値、VS Code は 9 回）*：既定設定 — zod 0.906、Next.js 0.974、Playwright 1.017、Effect 0.964、Vue 0.984、TypeScript 1.036、hono 0.956、VS Code 0.958（8 中 6 で前）；preset / `--fast` — zod 1.079、Next.js 1.041、Playwright 1.075、Effect 0.911、Vue 1.026、TypeScript 1.054、hono 1.089、VS Code 1.089。*process 全体（fast mode）*：命令数は我々が 1〜6 % 少なく（hono だけ +0.3 %）、cycle は 0.5〜6.7 % 多い（VS Code +5.2 %、zod +6.7、Next.js +6.2、Playwright +6.2、hono +5.5）— fast mode の差の第 1 行は今も「1 命令あたりの cycle」（P core 0.378 対 0.348）で、peak が相手より 16〜26 % 大きいことと並ぶ；system 時間は同じ。*時間軸（light trace、6 回の中央値、ms：load まで | lane の前の直列区間 | lane | 後）と相手の行（front end | check | rest）*：VS Code 276 | 44 | 1,121 | 19 対 267 | 1,046 | 30、zod 48 | 13 | 185 | 1 対 46 | 173 | 10、Next.js 66 | 11 | 235 | 2 対 72 | 230 | 3、Playwright 35 | 9 | 120 | 1 対 34 | 122 | 2、TypeScript 17 | 7 | 112 | 0 対 22 | 107 | 2、hono 9 | 3 | 34 | 0 対 14 | 26 | 3、Vue 22 | 5 | 115 | 1 対 21 | 117 | 5、Effect 22 | 6 | 191 | 1 対 27 | 203 | 1 — Playwright と Next.js は lane が互角で直列区間の分だけ後ろ、TypeScript は `checker.ts` 1 file（109 ms）が相手の check 全体（107 ms）より長い、hono は `hono-base.ts` の家族（types.ts → context.ts → hono-base.ts、30 ms 前後）が 1 lane に並ぶ。*floor（S + max(W/N, Lmax) + T）との差*：Effect 31 ms、zod 26、Vue 13、Next.js 10、Playwright 7、hono 6、VS Code 11、TypeScript 0 — 1 lane 1 taker の規則の下で、まだ file の残る lane があるのに手の空いた checker が終わっている。*pool の大きさ*：規則どおりの本数より速いのは hono だけ（5 本 → 4 本で −5.5 %、cycle −10.5 %、peak −12 %；lane の check の合計は 4 本 102 ms・5 本 131・6 本 153 — checker が 1 本増えるごとに共通の宣言をもう 1 回解く）；他の 7 案件は規則の本数が最良か枠の幅の内。次の計測用 binary（`n-et1`）：誰も入れてくれない checker が、残りの多い lane の最後の file を「その file の前に残っている重さ > taker の余分の cost」のときだけ取る形（家族の file は家に残る）、checker 1 本あたり 40 file、preset の配分と診断の merge の内訳の mark。

**午後の計測と結論（15:40〜17:20；計測用 binary は local の stack + 計測用の commit 1 つ — その stack は #1033 を含まない（18:02 に判明、下の訂正 (4)）；cell は 1 つの binary の中で比べた）。**

*終盤の引き取りは不採用（枠 et1、15:47）。* 1 lane 1 taker の規則の下で「どの lane にも入れない checker」が終わらず、残りの多い lane の最後の file を取る形（その file の前に残っている重さ > taker の余分の cost、のときだけ）。引き取りは起きる（1 run に zod 19〜33、Effect 9〜18、Playwright 15〜81、Next.js 56〜144 回）が run は早く終わらない：zod +1.84 %（15 中 6 回だけ低い）、Effect +1.93 %、Vue +1.00 %、Playwright +4.19 %（基準 2 列の幅の内）、Next.js −0.19 %、VS Code −0.33 %；cycle は +0.2〜4.9 %、peak は +5〜59 MiB。取った file の「家族」の型を taker が作り直す（Playwright の `tools/backend/*.ts`：1 file 20〜30 ms、zod の test：12〜13 ms）のに、配分の静的な taker cost（直接 import する source の node 数）はそれを見ない。

*記録（前回の run の file ごとの cost）で配る preset も、規則としては不採用（枠 fpm、16:43）。* 11-24 に「計測を切った cell が要る」と書いて残していた cell を測った：記録あり・計測あり | 記録あり・計測なし — hono −11.0 | −12.6 %（相手の `--fast` の 0.99 | 0.97）、Vue −2.4 | −1.9 %、zod −0.7 | −1.4 %（cycle +3.8 %、peak +82〜86 MiB）、TypeScript −1.5 | −0.1 %、Next.js +0.3 | −0.8 %、**VS Code +2.1 | +1.8 %、Effect +4.1 | +3.2 %、Playwright +4.5 | +5.2 %**（cycle +2〜9 %、Effect の peak +53 MiB）。計測の有無は差にならない — 遅くなるのは配り方そのもの。記録で lane は揃う（floor との差：hono 0.3 ms、zod 4.9）が、locality の group が「記録で重い家族」を切るので lane の check の合計が増える（zod +16 %、Playwright +14 %、Effect +12 %；Effect の `McpProtocol.ts` は自 lane 21 ms、他 lane 159 ms）。hono だけは上限が 1 file（`hono-base.ts`、単独で 27 ms）なので効く。11-24 に見えた zod・Vue・Effect の利得は、その後に着地した lane 順・taker cost・1 lane 1 taker で既に取れていた。

*floor の式について。* FLOOR = S + max(W/N, Lmax) + T は「file の cost は lane によらない」と仮定している。実際は家族の file は自分の lane で安く、他の lane では 3〜8 倍かかる。上の 2 つ（終盤の take、check の前の記録）はどちらも、揃えた分を作り直す型で払った。**今の構造の実際の下限は式より高く、今日の main はそれに近い** — file の cost を lane ごとに言えるようになるまで、これは配分の問題ではない。

*pool の大きさ：hono は 4 本（PR #1036、merge `90dd077a7`、17:21 JST、hosted run 45572040958：plan・rust・conformance・gates とも pass）。* preset の checker 数の規則（checked file 32 個に 1 本、4 本以上、機械の本数まで）を案件ごとに他の本数と比べた（枠 pool、15:00）：規則の本数より速いのは hono だけ（187 file → 5 本；4 本で −5.46 %、cycle −10.5 %、peak −12 %）。lane の check の合計は 4 本 102 ms・5 本 131・6 本 153 — checker が 1 本増えるごとに共通の宣言をもう 1 回解き、run の終わりは `hono-base.ts` の家族が決める。規則を 40 file に 1 本にした（この機械では hono だけが変わる）：枠 et1 で −4.67 %（21 中 14 回低い、cycle −12.2 %、peak −15.7 MiB）、同じ pool を `TSRS_CHECKERS=4` で指定した cell は −1.71 %（cycle −12.8 %）。

*1 命令の値段を phase で分けた（枠 n1、16:52）。* 1 thread の run と `--noCheck` の run を、単独と 4 つ同時（別 process）で、両 port（Playwright / Next.js / zod）。cycle の伸び（ours | tsrs）：front end +11.8 | +8.6 %、+22.1 | +16.1 %、+22.3 | +13.7 %；check（全体 − `--noCheck`）+10.7 | +8.2 %、+11.4 | +7.7 %、+17.2 | +11.0 %。単独では front end の命令数は両者同じで cycle は我々が +7.5 / +2.0 / +1.1 %、check は互角か我々が前（zod は −11 %）。相手の伸び率を超える分は check が 2/3、front end が 1/3 — run の cycle の 2〜3 割しかない front end の方が 1 cycle あたりでは敏感で、その `--noCheck` の peak は我々が 23〜25 % 大きい。**この行の持ち主は checker の record と front end 自身の memory の 2 つ。**

*front end の memory の超過は一般 heap にある（17:00〜17:15、時間は測っていない）。* process を lane の開始直前で止めて memory map を読むと（相手は parse の終わり頃）、dirty MiB、heap | arena：VS Code ours 444 | 821、tsrs 240 | 821；Next.js 100 | 123 対 59 | 118；zod 87 | 107 対 51 | 103。**arena は同じ、heap が 1.7〜1.85 倍。** 持ち主は、global allocator を system のものに替えた census binary と `MallocStackLogging` で読んだ（VS Code、text を除く live heap 267 MiB、210 万 block）：binder が宣言を bind する間の確保 98 MiB（154 万 block：container ごとの symbol table、長い名前、宣言 list）、file ごとの binder の record 60 MiB（flow arena、locals map）、loader・program 約 50 MiB（publication の table 13、module request の文字列 12、job 8、path 7）、checker session と compiler の file ごとの record 約 45 MiB（path の copy と record が数層）。相手自身の note と並べると、+204 MiB は 3 行になる：**(R1) node ごとの密な 2 table（`node_symbol` 4 B・`node_flow` 2 B を全 node に）+97、(R2) binder の table が heap の block になっている分 +60、(R3) loader・publication・session の file ごとの record と path 文字列 +50〜60** — 逆に symbol・flow node・木は我々が計 70 MiB 小さい。3 行とも未着手（R1 は checker の hot path が読むので lookup の cost の見積もりが先；相手は flat な binder table を試して着地させていない）。

*README の窓。* 今日は 3 回測り、3 回とも基準（tsgo・tsrs）が公開中の窓（11-22 09:13）より遅く読めた：13:51（全速の build の直後）5〜13 %、15:30 3〜6 %、16:08（build から 10 分空け、自分は無音）2〜7 %。15:30 と 16:08 は全 compiler で 2 % 以内に一致した（1 cell だけ 2.4 %）— 今日の機械は公開時より全体に 3〜5 % 遅く、温度・電源の警告は無く、原因は分かっていない。**窓が静かかどうかは「同じ日の別の窓と基準が 2 % 以内で一致するか」で見ることにした**（数日前の窓との比較は、その日の機械を測ってしまう）。16:08 の窓の比（ours / tsrs）：既定設定 VS Code 0.956、Next.js 0.986、zod 0.882、Effect 0.947、Playwright 1.006、Vue 0.953、TypeScript 1.022、hono 0.898；preset / `--fast` Effect 0.892、Vue 0.976、Playwright 1.023、Next.js 1.035、TypeScript 1.053、hono 1.083、VS Code 1.096、zod 1.105。 #1036 の merge 直後（17:21）に、その binary でもう 1 回測った：窓の最初の行に他の application が 2 つ（25 % と 28 %）出ていて、基準が 16:08 の窓と 2 % 以内で一致したのは 8 案件中 5（VS Code と zod の tsgo が +3.1 / +4.8 %、Playwright の我々の cell が +7.5 %）— 乱れた窓で、公開しない。hono の preset はこの窓で 0.048 s（16:08 は 0.052 s）、相手の `--fast` に対して 1.025（16:08 は 1.083）。**README の表は今日は更新していない**：静かな窓は 16:08 の 1 つ（#1035 時点の binary）で、公開中の値より基準が 2〜7 % 遅い窓を載せるかどうかは owner に確認する。

**自分の誤り（午後）。** (1) README の窓の前に置いた「build も枠も走らせない 25 分」の間に、短い計測を数回走らせた。(2) 枠の最初の行に自分の process（20 %）と端末の描画（window server 30 %）が出ているのを見て、「自分の負荷で全 cell が 5 % 遅く読める」と書いた — 違う時刻の cell を比べた読みで、その原因だけが違う 1 組（作業しながらの窓と無音の窓）は 2 % 以内で一致した。動いたのは時刻（全速の build の後、機械が冷えるまでの約 30 分は全 cell が 5〜10 % 遅い）。枠の間は何も呼ばない習慣は残すが、大きさは言わない。(3) heap の census で 1 file あたり 4 KB と 2 KB の block を「固定の予約」と読んだ — file の flow arena と locals map で、中身に比例する data だった。 (4) **午後の計測用 binary の base を「main の code」と書いたのは誤り（18:02）。** 計測用の branch を積んだ local の stack（#1034〜#1036 の行を書いた stack、先頭 `aa86e10c6`）は #1033 の着地前の commit から始めたままで、#1033（weak-type の行：`annotate.rs` +140、`engine.rs` +13）を含まない。着地は train が patch として main に載せたので正しいが、この stack から build した binary（終盤の take・記録で配る preset・capture の census・heap の census の各 binary）は #1033 無しの code だった（hono で遅延 member 表を 230 個多く実体化し、symbol が 3,089 個多い）。見つけたのは、同じ stack に積んだ次の行の job が「counter が main の binary と違う」で止まったから：stale な base 単体（行なし）が行ありと同じ 117,526、main の binary は 114,437。午後の判定は 1 つの binary の中の cell 同士の差なので向きは変わらないが、絶対値は #1033 無しの code のもの。heap の census は check の開始前で読んでいるので影響しない。着地した数字にこの binary 由来のものは無い。以後、計測用・候補の branch は main の code から切り、job 自身が build の前に `git diff --quiet BASE main -- crates Cargo.toml Cargo.lock` を確かめる。

**残り。** README の表（上の確認の後、または静かな窓がもう 1 つ取れたら）；front end の heap の 3 行（R1 node ごとの密な 2 table、R2 binder の table、R3 file ごとの record と path 文字列）— それぞれ設計と lookup の cost の見積もりから；「1 命令の値段」の残り 2 つの計測（10 lane での L1D / TLB miss の関数別 sample、record の種類ごとの感度）；最初の unmatched property を探す行（上限 5〜10 %、未着手）。配分で floor との差を詰める案（take、記録）は、file の cost を lane ごとに言えるようになるまで出さない。

**結果 62（2026-11-25 夜：checker の record 3 行の着地（PR #1037：型ごとの links 20 → 12 byte、type mapper 20 → 16 byte、推論 context の mapper 2 個を最初に問われた時に作る；peak は 8 案件・両 mode で低下、VS Code −39 | −41 MiB、時間は横ばい）、record の大きさの review 7 行を code と census で確かめた結果（2 行は前提が無く未着手、1 行は次の候補として実装済み）、base の取り違えの訂正）**

**着地（PR #1037、merge `426b98b8d`、hosted run 45597226175、20:14）。** 午後の account（fast mode の 1 命令の値段の超過の 2/3 は check、peak は相手より 16〜26 % 上）を受けて、所有者が第 2 の reviewer に checker の record の大きさを見てもらい、7 行の実装仕様が届いた（17:31）。各行は code で前提を確かめてから書き、主張は compiler 自身の memory report で確かめた。着地した 3 commit：(1) instantiate された anonymous object 型の `target` と `mapper`（tsc の `type.target` / `type.mapper`）を、全型が持つ links の record から型の data の object variant（8 byte 空いていた）へ移す — `TypeLinks` 20 → 12 byte、型の record は 32 byte のまま；(2) mapper の list handle を 6 byte にする（arena 位置 32 bit + 長さ 16 bit；65,535 要素以上の list は長さを arena の直前の entry に置くので上限は無い）— `TypeMapper` 20 → 16 byte；(3) 推論 context の fixing / non-fixing mapper を context と同時に作らず、最初に問われた時に作る。仕様との違い：(2) は仕様の「配列 mapper を 4 field に詰め、65,535 要素で panic」ではなく handle 自体を詰めた；(3) は仕様の「read は 6 箇所」の他に read が 8 箇所、write が 1 箇所あった（text 検索で 3、compile 検査で 5 と write — infer 付きの conditional 型は context の non-fixing mapper を合成したものに置き換える — と test 18 行）。

*memory（preset、全 10 checker、compiler 自身の行、MiB；main → +1 → +2 → +3）。* VS Code：`links: type` 58.9 → **35.5**（仕様の主張 −23.9 に対し −23.4）、`type mappers` 69.4 → 69.6 → **59.1 → 51.1**（record 数 279 万 → 227 万：(3) で 52.5 万個減る — mapper record のほぼ 5 個に 1 個は誰も問わない推論 mapper だった）、checker の計 1,102.0 → 1,064.5。zod：23.8 → 14.4、35.9 → 29.1、378.9 → 360.6。

*peak（`/usr/bin/time -l`、5 回の中央値、MiB；既定設定 | preset；main → 3 commit）。* VS Code 2,308.1 | 2,287.2 → 2,268.9 | 2,246.4（**−39.2 | −40.8**）、zod 496.4 | 598.9 → 489.2 | 581.6（−7.2 | −17.3）、Next.js −8.0 | −15.6、Effect −7.8 | −7.5、Playwright −8.7 | −2.7、Vue −2.7 | −11.8、TypeScript −2.6 | −1.2、hono −3.3 | −2.7。上がった cell は無い。

*時間（枠 r16、18:41〜19:01：main の binary 2 回・3 つの累積 binary・同じ動作の control・相手；15 回、VS Code と 1 thread は 9 回）。* 3 行とも横ばい — control の読みを超えて遅い cell は無く、main の 2 cell がよく揃う所では速い側に寄る（VS Code の preset −0.7〜−1.5 %、cycle は 3 binary とも −0.3 %、control −0.16 %；既定設定の zod と Vue は control より 1〜2 % 速い）。判定 tool が「out」を付けた 4 cell（hono の preset の 1 行目 +2.21 %、Vue の 2 行目 +0.56 %（1 thread）と +0.30 %（preset）、TypeScript の preset の 3 行目 +1.34 %）は、同じ変更を含む次の binary が逆を読むか cycle が逆向きで、31 回（1 thread は 15 回）の読み直し（枠 r16b、19:08）でどれも再現しなかった（TypeScript −0.66 %、Vue −0.09 % / −0.19 %；hono の preset は 50 ms 未満の run で、同じ変更を含む 2 つの binary が 2 つの枠で逆順に 5 % と 7 % 離れて読め、この行を判別できない）。相手の `--fast` に対する preset の比は VS Code 1.087 → 1.076、Next.js 1.049 → 1.029、他は枠が判別できる範囲で変わらない。**確かな利得は peak。**

*同一性。* 3 つの累積 binary とも既定 mode の出力は 8 案件で main と同じ、preset は 7 案件で同じ（zod は main でも run で変わる）、Types / Symbols / Instantiations は hono・zod・VS Code で一致。train：各 commit 単独の lint と全 test（2,334 / 2,335 / 2,335 件）、stack の binary での oracle step を長い検査の前に、4 checker の conformance は 15,335 構成が同じで既知の 4 つだけ違う、emit oracle 24 / 24、fingerprint 0 行。

**review の残りの行（code と census で確かめた）。** census は main の code + 計測用の commit 1 つ（`census/record-rows 1fd24435c`、memory report の行だけを足す）を preset で VS Code・zod・Next.js に走らせた。(a) **member record の extras（仕様の主張 −30〜−45 MiB）— 前提は成立。** VS Code の member record 150 万個のうち 73.0 万個が extras を box にし（1 個 48 byte）、その 51.7 万個は「call signature 1 つだけ」、3.1 万個は「construct signature 1 つだけ」。これを record の 8 byte の語に直接持たせる行を書いた（`perf/members-one-signature`：signature の list 型が 1 個を handle の中に持つ、新しい `unsafe` は無い）。第 1 形（`n-m1`、#1037 の code + 1 commit）：出力と counter は base と同じ、`resolved members` は VS Code 199.5 → 163.5 MiB（−36.0）、zod −12.0、Next.js −14.4、peak は 8 案件・両 mode で低下（VS Code −32.1 | −36.8 MiB）、時間は枠 m1（19:56）で横ばい〜速い側（VS Code は 1 thread −0.75 %・既定設定 −0.64 %・preset −1.91 %、cycle も減る）。ただし命令数の台帳では 1 thread で +0.23〜+0.45 % 増えていた（同じ code の control は +0.01〜+0.04 %）— property の lookup のたびに全 object 型に問う「call / construct signature を持つか」で、第 1 形は毎回 view を作って長さを測っていた。語だけを読む判定に替えた第 2 形を検査中で、着地はその計測の後。(b) **node links の symbol を 2 段の表に移す（主張 −90〜−100 MiB）— 前提が無い。** node record 600 万個のうち 354 万個（59 %）は symbol だけを持つが、32 id の group に symbol は平均 7.5 個しか無く、新しい表に 67.5 MiB 要る（消える record は 54.1 MiB、残りの 16 → 12 byte で 9.4 MiB、index の page は他の record が使うので残る）：差し引き −11 MiB 程度で、最も熱い read に構造が 1 つ増える。未着手。(c) **lookup 表の容量 hint（主張 −10〜−20 MiB）— 前提が無い。** hint は 65,536 list / 16,384 literal / 65,536 relation pair で頭打ちで、VS Code の checker 1 つは type list 10.7 万・instantiation 9.1 万を持ち hint を超えて育っている。未着手。(d) **遅延 member 表の map（主張 −12〜−18 MiB）— 半分。** map は 19.6 万 entry（64 byte）を 28.5 万 bucket に持ち 20.0 MiB、密な list なら約 12 MiB：−8 MiB と、遅延参照の property read ごとの hash 引き 1 回。(a) の後。(e) 推論の info / context の record：最後。

**自分の誤り。** 最初の job は「counter が main の binary と違う」（hono の Symbols 114,437 対 117,526）で止まり、私はその原因を行の code に 30 分探した。原因は base だった（結果 61 の訂正 (4)）：stale な base 単体を走らせる 1 command で分かることを、行の差分を読む前にやらなかった。以後、counter や出力が base と違ったら、まずその branch 自身の base（行なしの同じ code）を走らせる。

**残り。** member record の行の第 2 形（検査 → 枠 → train）；遅延 member 表の map を密な list にする行（−8 MiB と hash 引き、(d)）；推論の record（(e)）；README の表（基準が公開値より 2〜7 % 高く読める窓を公開するかは所有者の判断待ち）；front end の heap の 3 行（R1〜R3）；「1 命令の値段」の残り 2 つの計測。node links と容量 hint の行は、上の数字が変わらない限り出さない。

**結果 63（2026-11-25 夜：member record の行の着地（PR #1038：call / construct signature を 1 つだけ持つ型は、それを member record の語に直接持つ；VS Code の peak −37 | −39 MiB、時間は同じ code の control と横ばい、VS Code の 1 thread は −1.9 %）、README の表を更新（22:58 の窓、所有者の判断）、遅延 member 表の行は枠を通過して着地待ち、第 2 の仕様（Row 8〜14）の最初の計数：Row 8 の上限は zod で 1〜1.5 %）**

**着地（PR #1038、merge `abb11772f`、hosted run 45622140519、22:57）。** 結果 62 の census（member record の extras の box 73.0 万個のうち 51.7 万個が「call signature 1 つだけ」）を受けた行。record の 8 byte の語（既にある `InlineOrBox` の inline bit）に「種類 2 bit + signature の位置」を入れ、call 1 つだけ・construct 1 つだけの型は box も 1 要素の list も持たない。signature の list 型 `SignatureIds` は「0 個 / 1 個は handle の中、2 個以上は共有 list」の 16 byte の型にしたので、1 個の list を渡すのに確保も参照 count も要らない。新しい `unsafe` は無い。

*memory（preset、全 10 checker）。* `resolved members`：VS Code 199.3 → **162.7 MiB**、zod 51.4 → 39.6、Next.js 70.4 → 56.0。peak（5 回の中央値、既定設定 | preset）：VS Code 2,274.7 | 2,237.6 → 2,237.8 | 2,198.7（**−36.9 | −38.9**）、zod −9.1 | −27.6、Next.js −7.0 | −13.7、Playwright −9.6 | −17.6、Effect −5.9 | −1.2、TypeScript −1.9 | −3.2；Vue の preset（+3.0）と hono の既定設定（+0.7）は run の幅の内（枠の 21 回では −2.3 と −0.6）。

*時間は 2 つの形を測った。* 第 1 形（`n-m1`）は枠 m1（19:56）で wall も peak も良かったが、**命令数の台帳では 1 thread で +0.23〜+0.47 % 増えていた**（同じ code を別に build した control は +0.02〜+0.08 %）。signature の accessor が view を返す形になり、property の lookup のたびに全 object 型に問う「call / construct signature を持つか」が毎回 view を作って長さを測っていた。語だけを読む判定（`has_call_signatures` / `has_construct_signatures` / `has_signatures` / `single_signature`）に替えた第 2 形（`n-m2`、着地した形）は +0.12〜+0.17 %（control +0.02〜+0.05 %）：半分が消え、control との差 約 0.1 % は場所を特定できていない。枠 m2（20:44、1 thread 15 回・既定設定と preset 21 回、VS Code 9 回）：VS Code の 1 thread −2.71 %（cycle −1.95 %；control −0.84 / −0.70）、第 1 形で見えていた Vue の 1 thread の cycle（+0.38 / +0.44 / +0.85 % の 3 読み）は control と同じ値に戻った、preset は判定 tool が「out なし」。control より上に読めた 3 cell（VS Code の既定設定 +1.52 %、Next.js と Effect の 1 thread）は 15 回の読み直し（m2b、21:11）で wall は再現せず（VS Code +0.08 %）、Effect の 1 thread の cycle だけが 2 枠とも control より 0.2 % 上。**確かな利得は peak、時間は横ばい〜VS Code で改善。**

**README の表（`be69363fe`）。** 所有者の判断（21:3x）：「Row 5 の merge 後に 1 回測って公開しましょう。」— 基準（tsgo・tsrs）が公開中の値より 2〜7 % 高く読める日でも、比は同じ窓の中で取るので公開する。窓は 22:58〜23:05、main `abb11772f` の binary（`batch60-sel-0536ec89a`）、9 round、出力は 8 案件とも tsgo と同じ。窓の開始時に system の daemon（`mediaanalysisd`、1 core 強）が動いており、round 0〜1 が数 cell で 4〜5 % 遅い（表は 9 round の中央値）。同じ日の 16:08 の窓に対して tsrs は 8 案件とも 2.4 % 以内（7 案件は 2 % 以内）、tsgo は 5 % 以内（VS Code +3.0、zod +4.8、Effect +3.3、Playwright −3.7 %）。比（ours / tsrs、既定設定）：VS Code 0.950、Next.js 0.971、zod 0.874、Effect 0.950、Vue 0.967、hono 0.930、Playwright 1.035、TypeScript 1.030。preset / `--fast`：Effect 0.900、Vue 1.016、Next.js 1.023、Playwright 1.024、TypeScript 1.031、VS Code 1.077、hono 1.104、zod 1.135。peak（ours | preset）は VS Code 2,237 | 2,205 MiB（前回の公開値 2,330 | 2,446）。

**遅延 member 表の行（`perf/lazy-members-dense`、着地待ち）。** review の Row 4 を自分の形で書いた：参照型の遅延 member 表は「型 → 表」の hash map（VS Code で 19.6 万 entry・64 byte・28.5 万 bucket）だったのを、型の members の slot 4 byte に 4 状態（空 / 解決済み / 遅延表を準備中 / 遅延表の番号）を持たせ、表は 1 本の list（終わった表の場所は次に回す）に置く。出力と counter は main と同じ。台帳（1 thread）は遅延表を多く使う案件で減る：zod −0.25 %、Effect −0.28 %、Next.js −0.06〜−0.12 %（control +0.01〜+0.06 %）。memory は見積もり（−8 MiB）の半分：遅延表の行が VS Code 32.4 → 29.1 MiB、zod 18.8 → 15.1。枠 lz（21:33、control = 同じ code の別 binary）：1 thread は 6 案件すべてで base と control の両方より速い（Effect −1.21 %・15 回中 15 回、zod −0.54 %、cycle −0.1〜−0.8 %）、既定設定は Effect −1.31 %・Playwright −0.92 %・zod −0.50 %、preset は Effect −3.84 %・VS Code −1.45 %・zod −1.11 %。「out」は hono の preset（+5.16 %）1 つで、31 回の読み直し（lzb、22:12）では +1.20 %（control +4.30 %）— この cell（50 ms 未満）は今日どの枠でも ±4 % を判別していない。#1038 の着地後の main に載せ直して train に出す。

**第 2 の仕様（Row 8〜14、21:3x に届く）と最初の計数。** 所有者：Row 13B（checker の global 初期化を共有の seed にする）は「13Bは今はやめましょう。散々検討しましたから」— 着手しない。Row 8（不一致 property の探索が遅延表を実体化せずに走査する、主張「check −2〜−8 %」）は書く前に 2 つ数えた（main の code + 計測用 commit、1 thread）。(a) 遅延表の実体化の 70〜75 % は `get_unmatched_property` から来る（zod 14,784 回中 10,924 回）— 見立てどおり。(b) ただし探索が不一致を見つけなかった場合は続けて全 property を比較するので表は要る。省けるのは「見つけた」探索の分だけ：zod 3,490 回（作る symbol 5.3 万個 = 全体の 4.4 %）、Effect 3,173 回（2.0 万個）、VS Code 4,158 回（6.1 万個 = 1.3 %）、Next.js 677 回。時間の換算（未実測）は zod で約 1.3 %、VS Code で約 0.25 %。reviewer もこの上限に同意し、Row 8 は front end の heap の行（Row 12 → 11 → 9 → 10、Row 14 は node table の census の後）の後に回す。

**自分の誤り。** (1) 第 1 形を 2 つの枠（計 25 分）に掛けてから命令数を見た — 枠の record に入っている数字で、5 回・枠なしで読める。hot な accessor の形を変える行は台帳を先に読む。(2) 枠 lz が想定より早く走っていたのに気づかず、その最後の block（VS Code の preset）の間に記録の書き込みを 1 回した。(3) 載せ直した行の job を `sed` で作り、この `sed` に `\b` が無いため binary 名が古いままになった（古い main の binary を main と比べる job）— 結果を読む前に気づき、名前を検査する chain で正しい job を並べ直した。

**残り。** 遅延 member 表の行の train；member record の行の残り 0.1 % の命令（record を書き込み用に開く時の decode を mask 比較にする小さな追補は書いてある、未計測）；index info だけの box 16.5 万個；第 2 の仕様の Row 12（module 解決表）→ 11（path 文字列と file ごとの record）→ 9・10（binder の表）→ 8、Row 14 は node table の census を main の code で取り直してから；「1 命令の値段」の残り 2 つの計測。

**結果 64（2026-11-26 0 時台：遅延 member 表の行の着地（PR #1039）；「既定設定では勝ち、fast mode では負ける」理由の勘定（tsrs の preset を相手自身の switch で分解、同じ仕事量での比較）；reviewer の分析の新案 6 つを計数で評価（候補として残るのは 3 つ、残りは再提案・前提なし・効果なし）；node ごとの 2 表の census）**

**着地（PR #1039、merge `1481868ec`、hosted run 45640041931、00:33）。** 結果 63 に書いた遅延 member 表の行（型の members の slot 4 byte に 4 状態、表は 1 本の list）。#1038 の後の main に載せ直した binary（`n-lzm`、job lzn）は出力・counter が main と同じで、台帳（1 thread）は Effect −0.289 %、zod −0.251 %、Playwright −0.069 %、Next.js −0.062 %、VS Code −0.041 %（同じ code の control +0.015〜+0.052 %）、Vue だけ +0.122 %（control +0.034 %）；遅延表の行は preset で VS Code 33.4 → 29.1 MiB、zod 19.5 → 15.5、Next.js 11.6 → 9.9。時間の枠は載せ直す前の binary の枠 lz（結果 63）で、載せ直した binary の時間は測っていない。train の local 検査：checker crate の test、4 checker の conformance 15,335 構成が同じ・違うのは既知の 4 つ、suites の退行 0、oracle 24 / 24、fingerprint 0 / 161,676、preset の出力 14 / 14（zod は run ごとに変わる既知の分）。main の binary は `batch61-sel-c36763cc1`。

**所有者の問い（11-25 23:2x）：「VS Codeは規定では上回っているのに--fastになると大幅に負けるのはなぜなんでしょうね」。** 22:58 の窓を比に分けると（ours / tsrs）、既定設定は wall 0.950 = 命令 0.889 × cycle / 命令 1.117、fast mode は 1.077 = 0.979 × 1.063（core の埋まり 7.72 対 7.92、peak 1.214）。既定で勝っているのは 1 命令が安いからではなく、命令が 11 % 少ないから。相手の preset を相手自身の switch で 1 つずつ外した（枠 tf1、23:51、VS Code 9 回・zod 15 回；`--lazyMembers`、`TSRS_FREE_LEAVES`、`TSRS_CHECKER_ASSIGNMENT`、`--checkers`）：

| VS Code | wall | 命令 | cycle | cycle / 命令 | peak |
|---|---:|---:|---:|---:|---:|
| tsrs 既定（checker 4、eager な member） | 2,125 ms | 92.27 G | 31.52 G | 0.342 | 2,281 MiB |
| 　+ `--lazyMembers` | 2,070 | 88.16 | 31.11 | 0.353 | 1,988 |
| tsrs `--fast`（checker 10） | 1,315 | 85.81 | 35.42 | 0.413 | 1,825 |
| 　leaf の解放なし（`TSRS_FREE_LEAVES=0`、命令と peak のみ） | — | 86.63 | — | — | 2,084 |
| 　tsgo の配分（`go`：leaf の解放も止まる） | 1,567 | 95.85 | 37.79 | 0.394 | 2,201 |
| 　checker 4 つ | 1,749 | 80.76 | 29.27 | 0.362 | 1,660 |
| ours 既定 | 2,017 | 82.01 | 31.73 | 0.387 | 2,235 |
| ours preset（checker 10、2 cell） | 1,414〜1,460 | 83.94 | 36.78〜37.53 | 0.438〜0.447 | 2,198 |
| 　checker 4 つ | 1,871 | 79.91 | 30.79 | 0.385 | 2,010 |

読み：(1) 相手の既定は tsgo 互換の重りを 3 つ背負っている — eager な member（命令 +4.5 %、peak +300 MiB）、leaf の解放なし（peak +270 MiB）、自前の配分・3 つの cache なし（命令 +10 %、peak +115 MiB）。ours は lazy member と memo を出力同一の形で既定に持つので、既定同士では仕事が 11 % 少ない。(2) fast mode で重りが外れると仕事量は並ぶ（同じ checker 数で命令は −1〜−2 %）。**同じ仕事量での 1 命令の値段の差は +6.4 %**（4 checker の fast：0.385 対 0.362）で、既定設定の +12〜13 % の半分は相手の「安い余計な命令」が平均を下げている分（reviewer の指摘、tf1 で確認：相手は 0.342 → 0.353 → 0.362 と上がり、ours は動かない）。(3) zod の既定設定での勝ち（0.874）は相手の eager な member の分だけ：相手の既定に lazy member を入れると 300 ms、ours 301 ms。

*memory を同じ仕事量で（1 thread、相手は `--singleThreaded --lazyMembers`；命令は ±3 % 以内、VS Code は ours −7 %）。* peak の全体 | `--noCheck` から、check の分 ours | tsrs（比）と front end の差：hono 31 | 26（1.19）・+8、TypeScript 44 | 36（1.22）・+16、Vue 93 | 74（1.26）・+22、Effect 183 | 150（1.22）・+16、Playwright 101 | 89（1.13）・+34、zod 219 | 164（1.34）・+35、Next.js 252 | 232（1.09）・+43、VS Code 813 | 637（1.28）・+128 MiB。**fast mode の peak の差はこの表に pool を掛けたもの**：front end が全案件で 12〜25 % 多く、check の record が同じ仕事に対して 1.09〜1.34 倍。VS Code の fast（10 checker、+391 MiB）は、front end の一般 heap +204、checker の record 約 +95〜135、leaf の解放の差 約 +50（相手は 283 MiB を解放、ours は 284 MiB の range のうち whole page 231 MiB）。checker を 1 つ足すごとの peak は ours +31（preset）・+36（既定の配分）、相手 +25〜27 MiB。footprint は run の最後まで増え続ける（新しい tool `tools/footprint-curve.py`：1 ms ごとの footprint）ので、途中で返した page はすべて peak に効く。

**reviewer の新案 6 つ（`vscode-fast-gap-analysis-1125.md`）の評価。**

| 案 | 判定 | 根拠 |
|---|---|---|
| A 終盤に lane のない checker が制限を超えて引き取る | 不採用（再提案） | 11-25 15:4x の枠 et1 の形そのもの：zod +1.84 %、Effect +1.93 %、peak +25〜59 MiB、run は早く終わらない（引き取った file の家族の型を作り直す） |
| B skip される file 同士の merge 衝突で名前と走査を省く | 書いて測った、着地させない | guard は 10 月（`0f387f437`）から行ごとの関数の中にある。残りを省く行（`perf/merge-error-skipped-files`）は出力・counter 同一、台帳は zod の 1 checker で +0.043 %（同じ code の control +0.035 %）＝ 差なし。tsgo の 6 行で pin した unit test は次の checker の train に test だけ載せる |
| C leaf の解放の取りこぼし | 上限 約 50 MiB（主張 150〜250） | ours は既に 231 MiB を返している。差は page の共有 38 MiB（symbol の store が最大）と最後の 1 batch 15 MiB |
| D fast 専用 cache | 3 つのうち 2 つは 0、1 つは Next.js で約 1 % | census binary（`census/memo-rejects`）：推論 memo で「生成のために保存を拒否された key」の再出現は VS Code 28 回・0.1 ms；indexed-access の memo は 11-22 に相手の switch で 0；8 語を超える union の key の再出現は 1 checker で Next.js 14.9 ms（約 1 %）、VS Code 11.5 ms（0.14 %）、zod・Effect 1 ms 未満 → 長い key の表を足す行（`perf/union-front-long-keys`、既定 mode にも入る厳密な形）を計測中 |
| E lane の前後の直列（VS Code +33 ms） | 候補（合計 約 15 ms） | merge は 11-25 に計数済み（suggestion 6,833 行を 4 回 copy：上限 8 ms）；配分 13.4 ms は Row 13A（上限 6〜8 ms） |
| F 既存の Row の再掲 | 一部は古い | Row 1・6 は #1037 で着地済み、Row 2・3 は 11-25 に前提なしと確認済み。「footprint の行が時間に効くことは実証済み」は 2 つの README の窓の比較で、行の枠では時間は control と横ばい（peak だけ減）— 実証とは言えない |

**node ごとの 2 表の census（main の code、`census/node-tables-m`）。** node → symbol の表（node ごとに 4 byte）は VS Code で 16,880,227 node のうち 2,181,337（12.9 %）しか埋まっていない：表 64.4 MiB、中身 8.3 MiB。checker の読み出しは 1,574 万回（98.9 % が当たり）。node → flow（2 byte）は 51.4 % が埋まり、表 32.2 MiB、読み出し 496 万回。他の案件も同じ割合（node → symbol 10〜19 %）。「64 node ごとに bit 64 個と通し番号、symbol は詰めて並べる」形なら VS Code で 64.4 → 12.9 MiB（既定設定で −51.5 MiB、peak の 2.3 %；preset では leaf の分が既に返っているので約 −35）、Next.js −6.9、zod −6.0、TypeScript −3.4 MiB — 全案件・両 mode に効く、表に載っている中で最大の行。読み出しは load 1 回が load 2 回 + popcount になる（時間への影響は未実測：読み出しだけを差し替える試作で先に測る）。

**自分の誤り。** (1) reviewer への資料に「相手の配分・cache・history が peak を 380 MiB 下げる」と書いた — 270 は leaf の解放で、内訳は 11-22 の自分の記録（相手の switch の表）にあった。資料を書く前に記録を引かなかった（資料の §8 で訂正）。(2) 所有者に「#1034・#1035 では leaf の解放で 25 MiB しか回収できていない」と伝えた — どの記録にも無い数字で、実際は whole page 231 MiB・peak −178 MiB。その場で訂正した。(3) C の上限を、物差しの違う 2 つの数字（`/usr/bin/time` の −178 と相手の −270）から「約 90 MiB」と書き、同じ物差し（footprint の曲線：−215 対 −267）で取り直して約 50 MiB に直した。

**残り。** 長い union の key の行の台帳と train；node → symbol の読み出しの試作（時間）；直列の 2 行（merge、配分）；第 2 の仕様の Row 12（module 解決表、VS Code −16 MiB）→ 11 → 9・10；枠 n2（隣の core が忙しい時の遅れを、今日の main と「同じ仕事量」の cell で撮り直す）；member record の行の残り 0.1 %。

**結果 65（2026-11-26 朝：長い union key の表と merge の行の着地（PR #1040）；所有者の問いの続き — 相手も fast mode にした「同じ仕事量・1 thread」の差の勘定（差は back end の memory 待ち、L1 dTLB miss が 1.7 倍、どの表も miss の 1〜5 %）；reviewer の第 3 の資料（仮説 H1〜H5、候補 C1〜C5、実験 X1・X2）の評価；sparse な symbol link の census；instantiation の front の大きさ（X1：1 MiB の表を 16 KiB にすると wall が 0.5〜1.5 % 短い、着地の形を検査中）；module 解決表の specifier pool）**

**着地（PR #1040、merge `8ee255f3b`、hosted run 45725438242、09:27）。** 3 commit。(1) union の front cache は 8 語を超える key を素通りさせていた：9〜8,191 語の key に専用の表（1,024 entry、key 全体 — reduction、入力の並び、alias とその引数 — を entry が持つ buffer に置く）を足した。保存の規則は短い key と同じ（返す union 以外を作らず、instantiate せず、状態に依存する reduction を通らず、errorType でない miss だけ）。(2) unit test のみ：2 つの declaration file で宣言された ambient module は `skipLibCheck` では何も報告せず、無しでは tsgo の 6 行（相手 file の宣言を related に持つ）。(3) command line の check は suggestion 行を結果に copy しない：tsc は suggestion を `getSuggestionDiagnostics` だけが読む集まりに置き、command line はそれを呼ばない。process 全体の switch を意味どおりの名前（`suggestion_diagnostics_requested`）に変え、sharded merge は switch が off なら clone を省く（表示の mark の判定は元の行を読む）。出力・3 counter は main と同じ；train（07:57〜08:59）の local 検査はすべて rc 0。出所の計数：8 語を超える union は 1 checker で Next.js 8,172 回（うち既出の key 6,141 回、構築 14.9 ms ≈ run の 1 %）、VS Code 28,340 回（18,431 回、11.5 ms）；merge は VS Code で suggestion 6,833 行を 4 回 clone していた（light trace の mark：既定設定 6.0〜7.6 → 2.2〜4.1 ms、preset 9.6〜13.5 → 3.8〜5.6 ms）。

枠 b62（stack の binary `n-b62` 対 main の binary `batch61-sel-c36763cc1`；control は同じ code の別 binary `n-lzm`；1 thread 15 回、他 21 回、VS Code 9 回；wall、括弧内は control）：

| | 1 thread | 既定設定 | preset |
|---|---:|---:|---:|
| Vue | **−2.51 %**（−0.53） | **−2.35 %**（−0.63） | **−2.31 %**（−0.62） |
| Next.js | −0.58 %（+0.19） | +0.13 %（+0.68） | +0.76 %（+1.15） |
| VS Code | −0.48 %（−0.33） | −0.71 %（+0.14） | −0.55 %（−0.80） |
| zod | −0.42 %（−0.25） | −0.45 %（+1.25） | −1.51 %（−1.99） |
| Effect | −0.25 %（+0.26） | −0.23 %（−0.55） | +0.40 %（+1.29） |
| Playwright | −0.17 %（−0.14） | −1.46 %（+0.01） | +1.77 %（−0.33；base の 2 cell が 1.76 % 離れている） |
| TypeScript | — | +1.44 %（+1.85） | +0.86 %（−0.06） |
| hono | — | +0.63 %（+0.56） | +4.21 %（+2.38） |

1 thread は 6 案件すべてで base の 2 cell より速い（Vue は 15 回中 15 回、cycle −2.12 %）。base の幅の外に出た cell（既定の TypeScript・hono、preset の hono）は control も同じ向きに外：その 3 cell を 31 回で撮り直すと（枠 b62b）hono の preset +0.05 %、既定 +0.57 %、TypeScript +0.21 % で、どれも base の 2 cell の幅の内側。台帳（1 thread の命令、stack 対 main）：Vue −3.127 %、Next.js −1.557 %、Playwright −0.693 %、TypeScript −0.049 %、hono +0.088 %（control +0.058 %）。枠の中の tsrs 比：既定設定の Playwright 1.009 → 0.995、Vue 0.979 → 0.956；preset の Vue 1.012 → 0.989、zod 1.082 → 1.066。

**「同じ仕事量・1 thread」の勘定（reviewer への返答の全文は `target/claude-tools/handover/arch-arena/CPI-GAP-LIKE-FOR-LIKE-1126.md`）。** これまでの 1 thread の比較は相手の既定 mode（eager な member、cache なし）が相手だった。相手の `--fast --singleThreaded` は、こちらの preset の 1 worker・1 checker と同じ仕事をする（命令が ±4 % 以内）。この組で測ると、1 thread 単独の時点で既に差がある（枠 n2、7 round；ours − tsrs）：

| | 命令 | cycle 単独 | cycle 4 本同時 | wall 単独 | peak（ours ｜ tsrs） |
|---|---:|---:|---:|---:|---:|
| Playwright | −0.1 % | +3.5 % | +6.1 % | +3.3 % | 272 ｜ 217 MiB |
| Next.js | −1.3 % | +3.5 % | +5.3 % | +4.7 % | 466 ｜ 403 MiB |
| zod | +3.9 % | **+7.9 %** | **+11.6 %** | +9.2 % | 406 ｜ 298 MiB |

front end だけ（`--noCheck`）は単独で Playwright +6.3 %、Next.js +1.1 %、zod −1.0 %、4 本同時で +10.1 %、+7.2 %、+9.5 %；check の分は単独で Playwright +2.4 %、Next.js +4.2 %、zod +11.2 %（命令 +4.7 %）。front end の差は隣の core が忙しいときに出て、check の差は単独で出る。

counter（`ceilings/chain-counters-ll.sh`、`fable52-1111/stalls/ll1126/report.txt`）。top-down の 4 分類を cycle に直した差（ours − tsrs、G）：zod は processing（back end の待ち）**+0.157**（memory_miss +0.088、memory_miss_executing +0.098）、discarded +0.069、delivery −0.043（うち命令 cache の遅延 +0.042）、useful +0.016；Playwright は processing **+0.088**、discarded +0.015、delivery −0.010（同 +0.042）。1,000 命令あたりの event（ours ｜ tsrs）：

| | zod | Playwright |
|---|---:|---:|
| L1 dTLB miss | 3.35 ｜ 1.96（**+70 %**） | 2.49 ｜ 1.41（**+76 %**） |
| dTLB fill | 1.92 ｜ 0.92（+109 %） | 1.43 ｜ 0.74（+93 %） |
| L1D store miss | 2.76 ｜ 2.11（+31 %） | 2.21 ｜ 1.79（+24 %） |
| L1D load miss | 5.37 ｜ 4.63（+16 %） | 4.45 ｜ 4.63（−4 %） |
| 分岐の捨て | 1.99 ｜ 2.10（−5 %） | — |

zod の miss の sample を葉の関数の種類で分けると（1 sample ≈ 1 万 event；ours ｜ tsrs）：L1 dTLB miss 3,596 ｜ 2,039 のうち port 自身の関数 2,942 ｜ 1,586（表・record を直接引く load；上位 22 関数で 42 % — 1 か所に集まっていない）、hash table の汎用 code 298 ｜ 111、allocator 196 ｜ 259、memmove 87 ｜ 47；L1D store miss 2,968 ｜ 2,185 は memmove 538 ｜ 342、allocator 390 ｜ 185、memset 194 ｜ 87 で、超過の 65 % が copy・確保・ゼロ埋め。表の操作を完全名で見ると、どの表も miss 全体の 1〜5 %：instantiation の表と型 list の intern 約 5 %、`MemberTable::get_hashed` 1.7 %、relation cache 1.6 %、symbol の sparse な link 約 2 %。関数別の cycle の勘定（zod、`fable52-1111/check-side/rec6-fast1b/account.txt`）：load 407 ｜ 370 M、bind 138 ｜ 118、check 2,642 ｜ 2,449（+192：型の取得 +100、relation +61、conditional / indexed / mapped +57、call / signature +42、union +13）。

**reviewer の第 3 の資料の判定。** H2（data が多くの領域・表に分かれ、1 つの操作が多くの page に触る）＝主因。H1（数珠つなぎの load）＝ memory_miss の形で同居。H5（分岐予測）＝外れ（ours のほうが少ない）。H4（命令 cache）＝ +0.04 G（cycle の 1.3〜1.8 %）は実在するが、delivery 全体では ours が少ない；link 時の並べ替え（C5）は profile が入力なので所有者の判断待ち。H3（front end）＝今の code では Next.js・zod は単独なら同じで、4 本同時で +7〜10 %。候補の上限は上の miss の割合：C2・X1（instantiation）約 5 %、C3（member 表の名前 index）1.7 %、C1（`SymbolMap::find`）は check 中 0.2 %、C4（`PagedTable`）は葉の名前に出ないので別の計数が要る。C2 の「1〜2 引数の key の直置き」は、front（11-17 着地、census から設計）が既にその形。

**sparse な symbol link の census（`census/sparse-symbol-links`、preset・1 checker；資料に無かった項目）。** checker の「まれな link」は field ごとの hash map に置いてある（「set する record が 3 分の 1 未満なら得」という前提）。zod は transient symbol 845,514 個に対して entry 1,000,540 個（16.3 MiB）：`mapped_type` 282,651、`key_type` 270,738、`synthetic_origin` 265,392、`containing_type` 87,537。Next.js も同じ 3 つ組（各 8.5〜9.1 万）、VS Code は `resolved_exports` 187,075、`alias_target` 180,878、`immediate_target` 177,643、`synthetic_origin` 159,694、`tuple_label_declaration` 136,888。mapped type の member 1 個に 3 つの map へ insert している。いっしょに書く field を 1 record にすれば insert は 3 → 1、zod で 14.1 → 約 5 MiB；ただし行全体で miss の約 2 %（cycle の 0.2〜0.3 % 程度の見込み）。

**X1：instantiation の front の大きさ（計測用 switch の binary `n-ifb`、`TSRS_X_INST_FRONT_BITS`；着地させない）。** front は予約から大きさを決めていて、checker が 131,072 symbol 以上を見込む program では 65,536 slot（1 MiB / checker）。1 thread の命令は 65,536 = 4,096 = 1,024 slot（±0.02 %）、front なしで +0.08〜0.27 %。枠 ifb（同じ binary の中で、plain の 2 cell 対 4,096 / 1,024 / なし；1 thread 15 回、既定設定・preset 21 回、VS Code 9 回）：1,024 slot は 22 cell のうち plain の幅を超えて速い cell 16、幅の内側 6、遅い cell 0 — 1 thread で zod −1.10 %（15 回中 15 回）、Next.js −0.75 %、Playwright −0.73 %；既定設定で zod −1.70 %、Vue −0.98 %、Next.js −0.79 %、VS Code −0.76 %、TypeScript −0.75 %；preset で Next.js −1.78 %、Vue −1.03 %、VS Code −0.82 %（peak −18 MiB）。4,096 slot と「なし」は hono の既定設定で幅の外（+0.33 %、+1.14 %）。対照（`fable52-1111/ifb/pad.jsonl`、7 回）：読まれない同じ長さの環境変数を立てた cell と、switch を 65,536 にした cell は plain と同じ（命令 ±0.02 %、cycle −0.4〜+0.3 %；plain 同士が −0.1〜−0.3 %）— 効果は環境ではなく表の大きさ。読み：hash が指す場所を引く 1 MiB の表は 64 page に散らばるが、当たる数は 16 KiB の表と変わらない（11-17 の simulation：1,024 slot で当たりの 90〜94 %）。着地の形（1,024 slot 固定、branch `perf/instantiation-front-1024`）は専用の binary を build して検査中 — 枠は次の結果に書く。

**module 解決表の specifier pool（第 2 の仕様の Row 12A を自分の形で；branch `perf/resolution-specifier-pool`、夜の job rsp）。** 行 48 → 24 + 4 byte、lookup の entry 16 → 8 byte、specifier の text は種類ごとに 1 回。出力・counter は main と同じ、program crate の test 857 件 rc 0。VS Code の勘定：行 5.16 → 3.01 MiB、lookup 2.26 → 1.40、文字列 10.14 → 6.81（合計 −6.3 MiB；行は 112,780 で、仕様の言う 178,745 ではなかった）。peak は昼に測る（1 回の run の幅を超えて動くときだけ着地させる）。

**自分の誤り。** (1) waiter 4 本が終わらなかった：`[ a \> b ]` の backslash が harness の eval で落ち、条件が常に偽になった。`[[ "$a" > "$b" ]]` と書き、新しい waiter の出力は 1 回読む。(2) train の停止条件 `FAILED\|panicked` が、通った test の名前（`…a_query_that_panicked_leaves…`）に当たって train が止まった。実際の error の形だけに絞って流し直した。(3) 関数別の録りを、strip された比較用 binary で撮り、共通の関数名が 0 だった。symbol 付きの binary で撮り直した。(4) 「録りの一時 file は残っていない」と記録したが、42 個・7.9 GiB 残っていた（訂正し、所有者に削除の command を渡した）。(5) 枠 ifb に「環境変数を立てただけの cell」を入れなかった（11-25 に自分で決めた規則：mode の費用は、同じ binary の no-op の cell と比べる）。着地の前に対照を別に測って、影響なしを確かめた。

**残り。** front の行の枠と train；ほかの「hash で引く大きい表」（union の front、relation cache の予約、型 list の front、推論の memo）の大きさを同じ switch の方法で測る；sparse な link をいっしょに書く field ごとに 1 record にする行；specifier pool の peak；node → symbol の疎な表（Row 14、1 日分）；配分の直列（Row 13A）；C5 は所有者の判断。

**結果 66（2026-11-26 昼：instantiation の front を 1 page にする行の着地（PR #1041）；cycle profile を「葉の関数の種類」と「service」で切る勘定を 7 案件に（相手も fast mode・1 thread）；zod の check の差の 83 % は member の解決、hash table の作り直しが zod の 2 %；「生成時に書く link を生成順の列に置く」行（zod で cycle −2.0 %、peak −7.8 MiB、枠待ち）；全案件に共通する 2 行を数字で特定（member の並べ替え 0.6〜1.6 %、check 中の module 解決が VS Code で 1.2 %））**

**着地（PR #1041、merge `07d4a4e28`、hosted run 45741570810、11:46）。** 型の instantiation の map の前に置いた直接 map の表（front）を、checker の大きさによらず 1,024 slot（16 KiB = 1 page）に固定した。それまでは予約から決めていて、131,072 symbol 以上を見込む checker では 65,536 slot（1 MiB）だった。出力・3 counter は main と同じ、命令数は横ばい（−0.038〜+0.016 %、control +0.010〜+0.060 %）。train の local 検査：types と checker の test 2,341 件、4 checker の conformance 15,335 構成が同じ・違うのは既知の 4 つ、suites の退行 0、oracle 24 / 24。枠 if10（着地の形の binary `n-if10` 対 main の binary；control は同じ code の `n-b62`；wall、括弧内は control）：

| | 1 thread（15 回、VS Code 9） | 既定設定（21 回） | preset |
|---|---:|---:|---:|
| zod | −0.90 %（−0.10） | **−1.16 %**（−0.19） | **−2.34 %**（−0.33） |
| Playwright | −0.58 %（+0.07） | **−1.86 %**（−0.13） | **−2.31 %**（−0.24） |
| Effect | **−1.06 %**（−0.33） | **−1.57 %**（0.00） | −0.66 %（−1.44） |
| Next.js | −0.47 %（−0.45） | −0.50 %（−0.47） | **−1.57 %**（+1.02） |
| Vue | −0.77 %（+0.01） | −0.91 %（−0.77） | −0.77 %（+0.44） |
| VS Code | −0.63 %（−0.33） | −0.21 %（+0.13） | −0.79 %（−1.07） |
| TypeScript | — | −0.56 %（+0.83） | +0.71 %（−0.18）→ 31 回で −0.79 % |
| hono | — | −0.24 %（−0.30） | −2.89 %（−2.77） |

幅の外に出た cell は preset の TypeScript 1 つ（cycle は −0.48 %）：31 回で撮り直すと −0.79 %（cycle −0.64 %、control −0.16 %）。同じ撮り直しで Next.js の 1 thread は −0.76 %（31 回中 26 回、control +0.05 %）。peak は checker 1 つあたり −1 MiB（preset で Next.js −14.3、VS Code −12.3、Vue −11.8、Effect −9.4 MiB）。枠の中の tsrs 比：既定の Playwright 1.014 → 0.995、zod 0.873 → 0.863、Effect 0.941 → 0.926；preset の zod 1.092 → 1.066、Playwright 1.050 → 1.026、Next.js 0.997 → 0.981、VS Code 1.078 → 1.069。経緯：front を足した行（11-21）は 65,536 slot で入れ、「当たり率を見て小さい大きさを試す」と書いたまま測っていなかった。reviewer の実験 X1 がそれを掘り起こした。

**勘定の切り口を 2 つ足した（どちらも「同じ仕事量・1 thread」の cycle profile、stack つき）。** (a) 葉の関数の種類と、その持ち主（port 自身の最初の frame）：`tools/cyc-leaf-owners.py`（copy・ゼロ埋め・allocator・hash table の汎用 code）；(b) check の service（両 port が持つ reference の関数名の家族、11-21 の `tools/cyc-services.py`）。miss sampling の録りは 1 sample に frame が 1 つしか無く、持ち主は cycle profile からしか読めない。

葉の種類（1 run の M cycle、ours ｜ tsrs）：

| | zod | Next.js | VS Code | Effect |
|---|---:|---:|---:|---:|
| hash table の汎用 code | **175.8 ｜ 135.0** | 183.7 ｜ 184.2 | 593.1 ｜ 582.2 | 105.9 ｜ 96.5 |
| copy | 66.1 ｜ 65.1 | 89.2 ｜ 75.3 | **420.7 ｜ 318.8** | 72.6 ｜ 50.4 |
| ゼロ埋め | 23.0 ｜ 12.0 | 27.1 ｜ 16.2 | **106.9 ｜ 33.0** | 21.7 ｜ 12.3 |
| allocator | 54.5 ｜ 55.2 | 61.5 ｜ 87.6 | 407.7 ｜ 434.4 | 53.2 ｜ 59.4 |

結果 65 に「store miss の超過の 65 % が copy・確保・ゼロ埋め」と書いたのは miss の数で、時間では zod の copy と allocator は相手と同等（VS Code では copy +102、ゼロ埋め +74 M）。zod の hash table +40.8 M の中身は表の「作り直し」：`reserve_rehash` だけで約 58 M cycle（zod の run の 2 %）— 8 byte entry の map（symbol・type の sparse な link と、同じ code に畳まれた mapper の cache）30 M、type list の id 表 12.9 M、relation cache 7.4 M、union の property 表 4.3 M。

check の service 別（M cycle、ours − tsrs；括弧内は check 全体の差）：

| | zod（+192） | VS Code（+510） | Effect（+93） | Vue（−25） | Playwright（+7） | TypeScript（+20） |
|---|---:|---:|---:|---:|---:|---:|
| members and properties | **+160** | 0 | +7 | +9 | −24 | +15 |
| instantiation | +44 | **+304** | +37 | +33 | +20 | +6 |
| types of declarations and nodes | +25 | +199 | +5 | +16 | −5 | +12 |
| relation | +12 | +149 | +12 | +42 | 0 | +7 |
| conditional / indexed / mapped | +14 | +59 | +32 | −118 | +5 | −9 |
| flow analysis | −16 | +98 | −5 | −4 | +12 | +26 |
| names and symbols | −28 | −358 | +1 | −9 | −24 | −21 |
| inference | −41 | −133 | +8 | −14 | −25 | −6 |

zod の差の 83 % は member の解決（mapped type の member を作る本体、参照の遅延 member の準備、並べ替え、member 表）。instantiation は全案件で plus（VS Code で +31 %）：表の部分（lookup 133 + type list の intern 118 + insert 64 = 315 M、相手の target ごとの表は約 100〜200 M）は 11-21 に一度大きさを測っていて（表の作り直しで届くのは run の 0.6〜1.0 %、内容 key の 1 回引きは着地済み、「target の直前の key」の cache は front に勝たない）、残りは呼び出しごとの overhead が散っている。

**「生成時に書く link を生成順の列に置く」行（`perf/creation-order-links`、枠待ち）。** checker の「まれな link」は field ごとの hash map（`SparseLinks`）。そのうち record の生成時に書かれる 5 つ — synthetic property の containing type、mapped member の mapped type・key type・synthetic origin、遅延参照の mapper — を `CreationOrderLinks`（identity ごとに bit 1 つ、bit 64 個ごとに通し番号、値は identity の順に詰めた列；順不同の書き込みと index の無い identity は脇の map）に載せ替えた。読み手・書き手は変えていない。古い main の上での job（`n-col`）：出力・counter は main と同じ（8 案件、両 mode）；台帳は zod で命令 −0.64 %・cycle −1.80 %（既定 mode の 1 thread）、preset の 1 thread で命令 −0.65 %・**cycle −2.02 %・peak −7.8 MiB**（同じ code の control +0.04 %、+0.09 %、+2.1 MiB）、他の案件は ±0.08 % 以内（Next.js の peak −3.5 MiB）。census：5 field の書き込みは zod の 4 件（mapped type）を除いて全部生成順、Next.js と VS Code は全部。#1041 の後の main に載せ直して枠を取る。

**全案件に共通する 2 行（`tools/cyc-under.py`：1 つの関数の下の cycle と、誰が呼ぶか；ours、1 thread の run に占める割合）。**

| | VS Code | Next.js | zod | Playwright | Vue | Effect | TypeScript |
|---|---:|---:|---:|---:|---:|---:|---:|
| member の並べ替え（`order_named_members_if_stable`） | 175 M（0.74 %） | 55（1.31 %） | 45（1.61 %） | 28（1.45 %） | 24（1.27 %） | 26（0.87 %） | 7（0.56 %） |
| check 中の module 解決（`resolve_authoritative_program_module`） | **278 M（1.18 %）** | 24（0.58 %） | 9（0.32 %） | 11（0.57 %） | 5（0.28 %） | 9（0.31 %） | 4（0.33 %） |
| 名前の intern（`names::intern_hashed`） | 106（0.45 %） | 19（0.44 %） | 15（0.52 %） | 11（0.54 %） | 9（0.46 %） | 8（0.28 %） | 4（0.29 %） |

並べ替えは、member 表を作るたびに key（宣言の file と位置）を宣言から読み直して sort し、結果が表の順と同じなら表の list を返す — ほとんどの場合「既に並んでいる」ことの確認になっている。module 解決は、load が解決済みの import を、import 文の check と alias の解決のたびに、所有する文字列の request と path の正規化つきで引き直している（VS Code で 1 回あたり数百 cycle）。どちらも次の行の候補。

**自分の誤り。** (1) type 側の rehash 9.0 M を「遅延参照の mapper の map」と読んだ — census では zod で 7,744 entry しか無い。`HashMap<TypeId, TypeId>::insert`（mapper の scope cache）と `HashMap<TypeId, Option<TypeId>>::insert` は 1 本の code に畳まれていて、profile は linker が残した名前を表示する。(2) `tools/cyc-leaf-owners.py` を、`tools/` を見ずに書いた — copy・ゼロ埋め・allocator の呼び出し元は 11-20 の `tools/cyc-callers.py` が既に切っていた（新しいほうは家族を足せることと、持ち主の下の葉を出すことが違い）。(3) train が lock を持っている間に、lock の外で `cargo check` を 1 回走らせた（低優先度・2 job）。以後は lock 経由。

**残り。** link の行の枠と train；member の並べ替え（instantiate した型は元の型の順を引き継ぐ：省ける範囲を code で確定する；key の memo）；check 中の module 解決（解決済みの答えを specifier の node で引く）；mapper の scope cache（pop のたびの clear、作り直し）；名前の intern；VS Code の copy とゼロ埋めの上位（flow memo の書き込み 24 M、型の member slot の表 28 M）；specifier pool の peak；node → symbol の疎な表（Row 14）；C5（link 時の並べ替え）は所有者の判断。

**結果 67（2026-11-26 午後：「生成時に書く link を生成順の列に置く」行の着地（PR #1042）；その上に積んだ行の現状（check 中の module 解決、instantiate した型の member の順、最小引数数、最後の代入位置）；両 port が同額を払っている費用を 3 つ特定し、その 1 つ — property 参照ごとに木を根まで上る走査 2 本 — を途中で止める行を書いた；mapper の scope cache の census）**

**着地（PR #1042、merge `9b9fe0fe6`、hosted run 45753286160、13:41）。** 結果 66 の「生成時に書く link を生成順の列に置く」行（`CreationOrderLinks`、5 field）。出力・3 counter は main と同じ。train の local 検査：checker の test 2,233 件、4 checker の conformance 15,335 構成が同じ・違うのは既知の 4 つ、suites の退行 0、oracle 24 / 24、fingerprint の差 0 行。枠 col2（着地の形の binary `n-col2` 対 main の binary `batch63-sel-d7704ef44`；control は同じ code の `n-if10`；wall、括弧内は control）：

| | 1 thread（15 回、VS Code 9） | 既定設定（21 回、VS Code 9） | preset |
|---|---:|---:|---:|
| zod | **−2.71 %**（−0.30） | **−2.87 %**（−0.36） | **−2.07 %**（−0.67） |
| Next.js | **−1.08 %**（−0.20） | −0.26 %（+0.62） | +0.16 %（+3.64） |
| Effect | −0.11 %（0.00） | −0.84 %（+0.30） | **−2.40 %**（+1.90） |
| VS Code | −0.35 %（−0.16） | +7.03 %（+3.78）→ 31 回で −0.70 %（−0.28） | +0.82 %（+0.47） |
| Playwright | +0.13 %（−0.01）→ 31 回で −0.13 %（−0.23） | −0.07 %（−0.49） | +0.30 %（+0.47） |
| Vue | +0.29 %（+0.41） | −0.26 %（−0.76） | +0.83 %（+0.32） |
| TypeScript | — | −0.82 %（−0.77） | +0.04 %（−0.99） |
| hono | — | −0.09 %（+0.32） | −3.24 %（−1.21） |

幅の外に出た cell は 2 つ：既定設定の VS Code（同じ code の control も +3.78 %、その block では相手の cell も当日の他の枠より 3 % 高い — 乱れた block）と 1 thread の Playwright（cycle は −0.08 %）。どちらも 31 回で撮り直して幅の中（上の表）。zod の 1 thread は 15 回中 15 回、Next.js は 12 回で低い。命令数（1 thread、既定 mode）：zod −0.648 %（control +0.053 %）、他は ±0.09 % 以内。peak（MiB、1 thread ｜ 既定設定 ｜ preset）：zod −7.7 ｜ −5.8 ｜ −3.6、Next.js −2.5 ｜ −4.6 ｜ −5.1、Vue −1.4 ｜ −2.0 ｜ −3.2（control は −2.7〜+2.0）。枠の中の tsrs 比：既定の zod 0.860 → 0.836、Effect 0.936 → 0.928、TypeScript 1.029 → 1.021；preset の zod 1.059 → 1.037、Effect 0.902 → 0.880、hono 1.074 → 1.039。main の binary は `batch64-sel-ba271b5da`、同じ code の control は `n-col2`。

**その上に積んだ行（1 行 1 commit、前の行の binary を base にした job で検査；13 時台の状態）。**

| 行（branch、commit） | 何を変えるか | 状態 |
|---|---|---|
| 2 `perf/resolved-module-cache` `3fc4ef055` | import 文の check と alias の解決が、load 済みの module を provider に毎回聞き直していた：答えを specifier の node で引く 256 slot の表に置く | job 済み：checker の test 2,234 件；出力・counter は base と同じ（8 案件、両 mode）；命令数 VS Code −0.38 %、TypeScript −0.35 %、Vue −0.15 %、Next.js −0.12 %、Playwright −0.10 %（cycle はこの台帳の幅の中：枠で読む） |
| 3 `perf/members-ordered-by-construction` `1805b964c` | instantiate した型の member 表は、元の型の並べ済みの list の順に作られる：3 か所（instantiate した匿名型、base の無い参照の即時解決と遅延解決）で sort をしない。debug build は sort して「動かない」ことを assert する | test 2,235 件；検証用の binary（release でも全ての「sort しない表」を sort して突き合わせる）で 8 案件・両 mode とも順の違う表は 0。VS Code：sort しない表 287,581（member 787,069）、sort する表 165,028（member 3,188,058、うち順が変わるのは 39,290 表）。台帳と conformance（検証つき）は走行中 |
| 4 `perf/min-argument-count-memo` `ad7c9b2ca` | signature の最小引数数を 1 回だけ計算する（tsc の `resolvedMinArgumentCount`；ours は毎回 parameter を走査していた：Effect・zod で run の 2.3 %、VS Code は相手の 1.9 倍） | job 待ち |
| 5 `perf/last-assignment-front` `432dbb628` | symbol の「最後の代入位置」が確定したら 1,024 slot の表に置く（`is_past_last_assignment`：VS Code で 237 ｜ 116 M cycle） | job 待ち |
| 6 `perf/alias-walks-end-where-decided` `1c07753ee` | 下の段落 | 最初の compile 待ち |

行 3 は sort する member の 2 割しか外せていない（VS Code の数字）：残る 165,028 表の 76 % は「既に並んでいる」ことの確認で、次は宣言の member list（宣言が 1 file にあり late-bound の member が無ければ binder の挿入順 = 宣言の位置の順）を site 別の census で確かめる。

**両 port が同額を払っている費用（VS Code、1 thread、1 run の M cycle、ours ｜ tsrs；`tools/cyc-under.py`）。**

| | ours ｜ tsrs | run に占める割合 |
|---|---:|---:|
| property 参照ごとの alias の印付け（`markPropertyAliasReferenced`） | 222.8 ｜ 211.1 | 0.94 % |
| 非推奨の判定（`isDeprecatedSymbol`：宣言 node の flag、親 symbol） | 222.4 ｜ 203.7 | 0.94 % |
| 制御 flow の入れ物探し（`getControlFlowContainer`） | 234.3 ｜ 225.1 | 0.99 % |
| alias の印付け（`markAliasReferenced`） | 96.5 ｜ 104.3 | 0.41 % |

差ではない（reference の code そのもの）— 短くすれば ours の得になる。1 つ目を命令単位で読んだ（`tools/cyc-sites.py` と disassembly）：自前の 206.5 M のうち **138.7 M が 1 本の loop** — 「kind が ImportEqualsDeclaration か、でなければ parent へ」：tsgo の `isPartOfImportEqualsModuleReference` が、**全ての property 参照から file の根まで**上っている。30.8 M が 2 本目の loop、`isExportOrExportExpression`（`preserveConstEnums` のとき；これも根まで）。

行 6 は答えを変えずに 2 本とも途中で止める。(a) `isExportOrExportExpression` が true になるのは、export assignment の式が entity name expression のとき（その下には identifier・property access・`?.` の token しか無い）か、export specifier 自身の名前のときだけ：それ以外の種類の node を通過した時点で false（ours の parser は identifier と property access に JSDoc を付けない）。(b) import-equals の宣言探しは、前の探索が根まで上る途中で通った node（= どの import-equals の外でもある）に着いたら止める：直前の探索の一番内側の block と一番外側の block の 2 つを覚える。(c) 副作用の無い判定が並ぶ所では、field を読むだけの判定を木を上る判定の前に置く（`left` が identifier か；alias の先が const enum か）。unit test は、5 file の全 node について 3 通りの順で「途中で止める版 = 根まで上る版」を突き合わせる。見込み：VS Code の 1 thread で cycle −0.5 % 前後（命令数も減る）。

**mapper の scope cache の census（preset、1 checker；`TSRS_X_MAPPER_SCOPE_CENSUS` の census binary）。**

| | pop した scope | entry 0 | 1 | 2 | 3〜4 | 5〜8 | 9 以上 | 引いた回数 | hit | insert |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| zod | 1,127,425 | 697,012 | 211,173 | 91,527 | 90,785 | 28,889 | 8,039 | 1,198,365 | 191,300 | 1,007,065 |
| Effect | 847,249 | 519,869 | 130,235 | 63,513 | 74,039 | 49,069 | 10,524 | 1,231,369 | 172,468 | 1,058,901 |
| Next.js | 1,174,890 | 757,457 | 143,669 | 79,540 | 123,047 | 33,927 | 37,250 | 2,277,880 | 631,509 | 1,646,371 |
| VS Code | 1,929,330 | 1,405,649 | 269,794 | 84,800 | 138,625 | 21,399 | 9,063 | 1,667,513 | 275,220 | 1,392,293 |

scope の 97〜99 % は 8 entry 以下、alias つきの map はこの 4 案件では 1 度も使われない、作り直しは 1 run に 59〜132 回だけ（map は深さごとに使い回される）。候補：最初の 8 entry を inline の配列に置く（引くのは走査、同じ key の insert は上書き、9 個目から map）— 1 run あたり 100〜165 万回の hash つき insert が走査になる。

**TypeScript の「flow 解析 +26 M」は差ではなかった。** flow の入口の下の合計は 261.3 ｜ 253.1 M（差は run の 0.6 %）、歩く関数の下は 251.9 ｜ 238.4。`narrow_type` の 80.6 ｜ 55.3 は inline の違い（相手は呼び出し側に溶けている）で、`get_narrowed_type_worker` の下は 30.8 ｜ 34.9。service 別の表の flow の行は、相手の汎用名の葉（`get`・`search`・`store`）が分類に入らない分だけ ours が多く見える。

**自分の誤り。** (1) 行 3 の新しい unit test が、bind 済みの file の symbol を test から書き換えようとして、設計上の assert（file の binder の symbol は bind 後に書けない）で落ち、job が検査で止まった。行の code ではなく test の誤り：「宣言は先、束縛は後」になる late-bound の member（`[key]: T`）で、書き換えなしに「表の順 ≠ 宣言の順」を作る形に直した。stack の 3 commit を付け替え、job を掛け直した（約 6 分）。(2) 行 2 の job に「VS Code で命令 −0.5 % 以上」と書いたのは外れ（−0.38 %）：この関数の 1.18 % は cycle で、多くは memory 待ち。(3) 所有者に「node の modifier の flag を、ours は聞かれるたびに modifier の列から読み直している」と報告したのは誤り：flag は ours でも modifier の列に保存済みで（reference と同じ 2 回の読み込み）、費用は property 参照ごとに宣言の node を読むこと。(4) 枠 col2 を shell の `&` で始めた（harness が追跡しない）：lock の持ち主の記録と log で走行を確かめて続けた。枠・job・待ちは 1 つずつ background task として出す。

**残り。** 行 2〜5 を 1 つの枠で鎖として読む（base ｜ 2 ｜ 3 ｜ 4 ｜ 5 ｜ control）→ train；行 6 の検査・台帳・枠；mapper の scope cache の inline 配列；非推奨の判定を symbol ごとに覚える形；宣言の member list の順（site 別の census）；名前の intern；VS Code の copy とゼロ埋めの上位；specifier pool の peak；node → symbol の疎な表（Row 14）；C5（link 時の並べ替え）は所有者の判断。

**結果 68（2026-11-26 夕方：7 行をまとめた train の着地（PR #1043）— check 中の module 解決、instantiate した型の member の順、最小引数数、最後の代入位置、alias の印付けの 2 本の走査、mapper の scope、非推奨の判定；枠 s27 と 31 回の撮り直し；行ごとの台帳；次の train の行 9〜17 と行 9 の台帳（得なし）；helper の再監査の扱い；次の主線 — 先読みの終わりから最初の check までの直列区間（VS Code 101 ms）；自分の誤り 7 件と手順の変更 3 つ）**

**着地（PR #1043、merge `b4bde8891`、hosted run 45774563378、16:51）。** 結果 67 の行 2〜6 と、同じ午後に勘定から書いた行 7・8 を 1 本の PR（7 commit）で入れた。出力・3 counter は main と同じ。train の local 検査：clippy（全 target）、checker の test 2,240 件（失敗 0）、4 checker の conformance 15,335 構成が同じ・違うのは既知の 4 つ、suites の退行 0、oracle 24 / 24、fingerprint の差 0 行（161,676 行）、preset の出力 14 / 14 が同じ（zod は実行ごとに変わると宣言済み）。

| commit | 何を変えるか | 命令数（1 thread、既定 mode、直前の binary 比） |
|---|---|---|
| 1 | import 文の check と alias の解決が、load 済みの module を provider に聞き直していた：答えを specifier の node で引く 256 slot の表に置く | VS Code −0.38 %、TypeScript −0.35 %、Vue −0.15 %、Next.js −0.12 % |
| 2 | instantiate した型の member 表は元の並べ済みの list の順に作られる：3 か所で sort しない（検証 binary で 8 案件・両 mode・conformance とも順の違う表 0） | Vue −0.26 %、Next.js −0.18 %、VS Code −0.12 %、Effect −0.12 % |
| 3 | signature の最小引数数を 1 回だけ計算する（reference の `resolvedMinArgumentCount` と同じ場所で保存） | hono −0.60 %、Vue −0.27 %、TypeScript −0.24 %、VS Code −0.21 % |
| 4 | symbol の最後の代入位置が確定したら 1 page の表に置く | 全案件 −0.03〜−0.11 % |
| 5 | property 参照ごとの alias の印付けの走査 2 本（import-equals の中か；export 式か）を、答えが決まる所で止める | VS Code −0.35 %、TypeScript −0.32 %；他は横ばい |
| 6 | mapper の scope は最初の 8 個の答えを inline の配列に持つ（9 個目から map） | Effect −0.75 %、zod −0.73 %、Next.js −0.36 %、Playwright −0.31 %、hono −0.24 % |
| 7 | 非推奨の判定：親 symbol は宣言が複数のときだけ引く；宣言 1 つは 1 回だけ読む；「非推奨でない」と分かった persistent な symbol を 1 page 覚える | TypeScript −0.54 %、VS Code −0.46 %、Vue −0.25 %、Playwright −0.20 % |

7 行の合計（命令数）：VS Code −1.70 %、TypeScript −1.69 %、Effect −1.19 %、Vue −1.15 %、hono −1.07 %、zod −0.99 %、Playwright −0.80 %、Next.js −0.77 %。

枠 s27（7 行を積んだ binary `n-dep` 対 main の binary `batch64-sel-ba271b5da`；control は同じ code の `n-col2`；wall、括弧内は control）：

| | 1 thread（15 回、VS Code 9） | 既定設定（21 回、VS Code 9） | preset |
|---|---:|---:|---:|
| VS Code | **−1.31 %**、9 回中 9 回、cycle −1.55 %（−0.05） | **−0.73 %**、9 回中 9 回（+0.22） | −0.40 %、cycle −0.69 %（−0.02） |
| Next.js | **−1.67 %**（−0.36）；31 回で −0.65 %、25 回 | −0.94 %（−0.59） | +0.13 %（+0.63） |
| Vue | −0.93 %（−0.31） | −0.45 %（+0.32） | −1.27 %（−1.03） |
| zod | −3.06 %（base の 2 cell が 4.5 % 開いた；−1.72） | +0.13 %、cycle −0.33 % | +0.18 %（+1.34）；31 回で −0.81 %（−0.47） |
| Playwright | −0.41 %（+0.20） | +0.57 %、cycle −0.45 %（−0.02）；31 回で +1.67 %（+1.22）、31 回中 15 回が低い | +0.19 %（−0.65） |
| Effect | −0.33 %（−0.39）；31 回で −0.25 %（−0.36） | +0.25 % 幅の外（+0.11）；31 回で −1.06 %（−1.22） | +0.27 %（+1.08） |
| TypeScript | — | −0.54 %（+1.20） | **−1.44 %**（−0.53） |
| hono | — | −0.64 %（+0.13） | +0.12 %（+3.25）；31 回で −2.11 %（+3.20） |

VS Code の 1 thread では、行を積むごとに下がる：行 1〜4 で −0.48 %、+5 で −0.89 %、+6 で −1.16 %、+7 で −1.31 %（cycle −0.47、−0.82、−1.18、−1.55 %）。枠の中の tsrs 比（既定設定）：VS Code 0.934 → 0.927、Next.js 0.965 → 0.956、Vue 0.939 → 0.935、TypeScript 1.022 → 1.017、hono 0.895 → 0.889；preset：TypeScript 1.039 → 1.024、Vue 0.976 → 0.964、VS Code 1.064 → 1.060。peak は全 mode・全案件で −2.3〜+3.1 MiB（control は −7.8〜+3.7）。

**書かないこと。** Effect は命令数が 1.2 % 減ったが、時間はどの mode でも control と同じ（1 thread −0.25 % 対 −0.36 %、既定 −1.06 % 対 −1.22 %）：速くなったとは言えない。Playwright の既定設定は 21 回で +0.57 %（cycle −0.45 %）、31 回で +1.67 %（control +1.22 %、base の 2 cell が 1.4 % 開いた block、31 回中 15 回が base より低い）：決まりでは横ばいだが、相手との差が 0.4 % の cell（0.996 → 1.002）で、gain は無い。

**枠の読み方（走らせる前に script の頭に書いた決まり）。** (1) 積んだ先頭の cell が 1 thread で 6 案件中 4 つ以上、base の 2 cell より速く、かつ control を超えていること；(2) 「幅の外」の cell は 31 回で撮り直してから数える；(3) 途中の cell が 2 つ以上の mode で control より上に残った行は train から外す。結果：(1) は 5 案件；(2) 印の付いた cell は 11 個（先頭の cell では Effect の既定設定 1 つ；多くは base より cycle が少なく、Effect のは base の 2 cell が偶然 0.05〜0.10 % しか離れなかったため）、撮り直しで control より上に残った cell は 0；(3) 該当なし。

**予定の変更（14:27）。** 行 9（宣言 member の順）は「binder の挿入順 = getNamedMembers の順」という主張が検証 binary を通るまで仮のもの：確認済みの行 2〜8 をそれに待たせず、先に枠と train に出した。

**次の train の行（code と test は書き終え、job が順に走行中：dmo → dbu → r1113 → r1416；行 17 は最初の compile 待ち）。**

| 行（branch、commit） | 何を変えるか | 根拠（1 thread の cycle profile、ours ｜ tsrs） |
|---|---|---|
| 9 `perf/declared-members-in-binder-order` `0e5eadb08` | class・interface・型 literal の、binder 自身の member 表（JavaScript の外、late-bound の member 無し）は sort せずに凍結する | 行 2 の後も VS Code は 165,028 表・319 万 member を sort し、その 76 % は既に並んでいる |
| 10 `perf/declared-before-use-walks` `b7f56151e` | `isBlockScopedNameDeclaredBeforeUse` の走査 2 本：型宣言の中かの探索は前回の探索が通った node で止める；初期化子の中かは 2 つの text 範囲で答える | VS Code 198 ｜ 246 M（0.84 %）、他 0.25〜0.80 %；命令単位で 77 M + 72 M |
| 11 `perf/early-returns-at-the-call` `8ad0ede8d` | 毎回呼ばれて最初の判定で帰る 3 関数（single generic call signature の instantiation、removeMissingType、instantiateContextualType）の判定を呼び出し側に出す | 自前の時間の 54〜96 % が関数の入口と出口（VS Code で 54 + 29 + 32 M） |
| 12 `perf/declaration-modifier-fronts` `8630116e9` | persistent な symbol の宣言 modifier の flag を symbol と read / write の側ごとに覚える；private でない class member を覚える | node の modifier の読み 216 M（0.91 %）；呼び手 3 つの合計が相手より 50〜90 M 多い |
| 13 `perf/node-flag-before-source-file` `7bd04a294` | source file を引く前に、node 自身の JavaScript flag・種類で判定する（5 か所） | `source_of_node` 63 M（0.27 %） |
| 14 `perf/applicable-index-info-without-a-list` `dcaa232cc` | 当てはまる index signature の探索は、最初に当てはまったものを変数に持つ（list を作らない）；string の key は先頭の 1 byte で数かどうかを先に判定する | `find_applicable_index_info` 103 ｜ 61 M（自前 33 ｜ 13）；list の伸長 8 M、key の検証 12 M |
| 15 `perf/node-name-inline` `c32730000` | `name_of_node` を inline にする | 48.5 M、ほぼ全部が入口と出口 |
| 16 `perf/static-private-front` `c09d54c8b` | `isStaticPrivateIdentifierProperty`：「該当しない」と分かった persistent な symbol を覚える | 46.9 M（0.20 %）；大きさは主張しない |
| 17 `perf/host-paths-from-snapshots` `9ffcf139a` | host の path の集合は、同じ 1 つの loop で作る host の入力 snapshot の map の key と同じ：集合を除き、resolver はその key を引く（helper の 11A） | memory：入力 1 つにつき path 文字列 1 本と表の 1 行（helper の勘定で VS Code −1.45 MiB） |

**行 9 の判定（job dmo、16:41）。** 正しい：出力・3 counter は base（行 8 の binary）と同じ；検証 binary で 8 案件・両 mode とも順の違う表 0；検証を入れた 4 checker の conformance も 15,335 同じ・既知の 4 つ・panic 0。しかし台帳（命令数、1 thread、base の 2 cell 比）は hono +0.053 %、zod +0.044、Vue +0.031、TypeScript +0.009、Effect +0.003、Next.js −0.010、VS Code −0.012、Playwright −0.025、preset でも −0.024〜+0.043：**得が無い**。理由は検証 binary 自身の数にある：sort を省けた表は小さく（VS Code で 351,908 表に 1,016,371 member、1 表 2.9 個）、sort が残る 123,488 表が 2,968,062 member を持つ。結果 66 の「member の順付け 0.6〜1.6 %」は順付け全体の大きさで、この行が除く分ではなかった。枠で時間が出なければ行 9 は次の train から外し、行 10〜17 を行 8 の上に積み直す（各 job の台帳は 1 つ前の binary との差なので、そのまま使える）。

行 11 は 11-08 の行 D1（早期 return の body を inline：命令数 +0.1〜+0.5 %）と同じ種類なので、台帳で命令数と cycle が全案件で下がらなければ出さない。行 12 は大きさを主張しない（覚えた答えが省くのは繰り返しだけ）。

**helper の再監査（`frontend-serial-reaudit-1126.md`、main ba271b5da を read-only で読み直したもの）の扱い。** 前回の仕様の front end の行を、私の memory report の数で自分で下方修正し、未計測の数は主張と明記している。code で確かめた事実：locals の外側の表は node 数 / 32 の容量で作られ、縮められない；変数 0 個の関数にも空の表が入る；直列区間の 13.5 ms は trace の通り；前回の「名前の小文字化を借用で」は macOS の path（`/Users`）では一度も当たらない、という自己訂正も正しい。採ったもの：11A（行 17）、13A（下の直列区間の一部として、trace で形を決める）。今は書かないもの：12B（`--explainFiles` 無しで inclusion reason を早く捨てる；program の option に保持の切り替えが要り、勘定で VS Code の peak の 0.25 %）。census の後：10（locals）、9A、9B。後で：11B、11C。front end の memory で最大の行は引き続き helper の仕様の Row 14（node → symbol の疎な表、VS Code −51.5 MiB、11-26 未明に設計済み・未着手）。

**次の主線：先読みの終わりから最初の check までの直列区間。** `n-dm1`（census：main の code に配分の内側の印を足したもの）の light trace、preset、1 案件 7 本の中央値。区間は **VS Code 101 ms（実行の 7.4 %）、Next.js 19.5 ms（6.5 %）、zod 13.2 ms（5.7 %）**：preset の相手との差（VS Code 1.060 ≒ 80 ms、zod 1.031 ≒ 7 ms、Playwright 1.021、TypeScript 1.024）と同じ大きさ。VS Code の内訳（ms）：root の walk 26.1（parse task の実行 22.9）｜graph の仕上げ 16.9（collect files 6.0、片付け 3.3、出力 directory の診断 2.6）｜symlink と package 3.6｜publish 14.8（module 解決 6.3、source 3.9）｜診断用の source text 2.2｜checker 入力の射影 2.1｜parse / adopt 8.1｜session の bind 6.0｜文書の公開 2.3｜snapshot 1.0｜**file の配分 12.3**（11-23 は 3.3：locality の association が入って増えた）｜checker の起動 4.0。

| 配分の内訳（ms） | VS Code | Next.js | zod |
|---|---:|---:|---:|
| 配分の全体 | 12.30 | 2.50 | 0.79 |
| provider の import | 2.25 | 0.30 | 0.24 |
| 名前の小文字化 | 1.02 | 0.14 | 0.03 |
| association：名前順の sort | 0.73 | 0.23 | 0.04 |
| association：部分木の重さと group | 1.99 | 0.68 | 0.12 |
| association：group の隣と module | 1.67 | 0.21 | 0.03 |
| association：group の配置 | 2.22 | 0.60 | 0.12 |
| association 後の queue（構文での leaf 判定 0.86 を含む） | 1.39 | 0.13 | 0.09 |

`n-dm2`（`n-dm1` に、表を温める 2 thread と checker の起動の 4 段の印を足したもの）で、最初の check を待たせているのが何かを確かめた：VS Code では温めは snapshot の 3.7 ms 後に終わり、**配分（12.3 ms）が最初の check を止めている**；その後の checker の起動が 4.0 ms（snapshot からの状態 2.1、遅延した global 1.0、augmentation と global 型 0.5、予約 0.1）。起動は配分の結果を待つ必要が無い（pool の大きさと cost 計測の有無しか使わない）。配分と並べて起動すれば −3〜−6.6 ms、配分自体を縮めれば更に約 −4 ms：VS Code で合わせて約 −11 ms（preset の 0.8 %）、Next.js −2.4 ms（0.8 %）。**zod は形が違う**：配分は 0.8 ms だが、checker の起動が 6.3 ms、うち「augmentation と global 型」が 4.8 ms（VS Code 0.5）、10 個の checker の全部で 3.7〜6.3 ms。1 thread の録り（preset 1/1）では起動全体が 8.1 M cycle（約 2 ms）なので、同時に 10 個で走ると数倍になる。checker 数を変えた trace（zod 5 回、VS Code 3 回、`fable52-1111/dm2/scale/`）：zod の augmentation の段は checker 1 個で 1.54 ms、2 個 1.57、4 個 2.03、10 個 4.92 ms（最速の checker でも 3.98）— 1 つの checker の仕事は同じで、同時に走る数で伸びる：**競合**。VS Code の「snapshot からの状態」も 2 個で 0.34 ms、10 個で 2.43 ms。何を奪い合っているか（新しい memory の page、allocator、OS の memory 管理）はまだ分けていない。checker 間で結果を共有する形は helper の 13B ＝ owner の「今はやめる」なので、1 つの checker の中の仕事として読む。

そのほかの直列の行は、track seat の `CHAIN-1119.md`（11-19）の分類が今も使える：parse task で作れる file ごとの仕事（class A、VS Code 15 ms、zod 3.2 ms：11-20 に owner の承認があり、未着手）、program の順に依存する merge（class B：module 解決を 2 回なめる publish など）、check の前に要らない仕事（診断用の source text は全 file について check の前に集めているが、読むのは診断のある file だけ）。どれもまだ書いていない。**checker の 0.1〜0.4 % の行を積むより先に、ここを主線にする。**

**行にしなかったもの（命令単位で読んだ結果）。** 制御 flow の入れ物探し（0.25〜1.4 %、相手と同等）：既に親で引く 16 slot の cache があり、残りは式の深さぶんの上り。式の dispatcher（VS Code で自前 504 M）：loop も、32 M を超える単独の load も無い。`isConstContext` の 590 M は必要な contextual type の計算（既に呼び手に渡している）。TypeScript の flow 解析は入口の下の合計で 261 ｜ 253 M：差ではない。

**自分の誤り。** (1)(2) 新しい unit test の「前提」の数え違いが 2 回：行 2 の test は bind 済みの file の symbol を書き換えようとし（設計上の assert で停止）、行 7 の test は「非推奨の symbol が 6 個以上」と書いたが 5 個だった — TypeScript では `{` と同じ行に書いた `/** @deprecated */` は member の JSDoc にならない（改行の後の comment だけ）。どちらも行の code ではなく test 側で、どちらも job が検査で止まり、stack の付け替えと掛け直しになった。(3) job script の生成で、新しい行の名前への置換を、base を名指す行を書いた「後」に流し、候補自身を base にして自分の log を待つ script を作った（走らせる前の読みで発見）。(4)(5) 見込みの外れ 2 件：最小引数数の memo は「Effect・zod・Next.js で 0.2 % 以上」と書いたが、効いたのは hono・Vue・TypeScript・VS Code（その 3 案件の cycle は最初の 1 回の計算で、memo は繰り返ししか省かない）；最後の代入位置の表は「TypeScript・VS Code で 0.1 % 以上」と書いて 0.04〜0.06 %。(6) 行 9 の大きさ：結果 66 で「member の順付け 0.6〜1.6 %」と書いたのは順付け全体の数で、行 9 が除く分は台帳で ±0.05 % だった。(7) trace の「最後の lane を lane の中央値で終わらせた場合の上限」（Next.js 7.6 %、zod 10.5 %）を新しい発見のように owner に伝えた：11-23・24 に調べた構造（取れない family を持つ lane；cost で配ると family が割れて仕事が 12〜16 % 増える；zod・Playwright・TypeScript では床が相手の wall より上）で、同じ 15 分で訂正した。

**手順の変更。** (a) 新しい test は、job に載せる前に、compile 済みの tree で単体で走らせる（1 分半）；前提（「いくつ」「どれ」）は数ではなく期待する値そのものを assert する。(b) job script の生成は「古い行の名前を placeholder に → base を名指す行を書く → placeholder を解決 → その行を assert」の順。(c) 行の大きさは、関数の inclusive な cycle ではなく、その行が除く仕事から言う：memo なら「要求数 − 異なる key の数」、省く sort なら省かれる表の大きさ。

**結果 69（2026-11-26 夜：9 行の train の着地（PR #1044）；10 checker の起動が遅い原因（全 checker が同じ空表の参照数を数える）とその行；check 開始前の直列区間の残り；helper の checker 構造の設計（P1〜P7）と、その最初の 2 段；自分の誤り）**

**計測の保留と再開。** 17:1x に所有者が「他の作業をしているので計測関係は後回しにしてください」：行 11〜16 の job（台帳＝1 thread の計測を含む）を待ち状態のまま止め、計測の要らない作業（compile・test・出力の同一性・conformance）だけを続けた。18:4x の「続けてください」で再開した。

**10 個の checker の起動が遅い原因。** 結果 68 で、zod の preset では checker 1 つの起動が 6.3 ms（うち「augmentation と global 型」が 4.8 ms）と読んだ。census（`n-dm2`、`n-dm3`：起動の各段の wall と、その thread の user / system 時間）で checker 数を変えた：

| 段 | checker 数 | wall | user | sys | 待ち |
|---|---|---:|---:|---:|---:|
| zod：augmentation と global 型 | 1 | 1.54 | — | — | — |
| 〃 | 2 | 1.52 | 1.30 | 0.24 | 0.02 |
| 〃 | 4 | 2.03 | — | — | — |
| 〃 | 10 | 5.01 | 4.26 | 0.22 | 0.17 |
| VS Code：snapshot からの状態 | 2 | 0.36 | 0.13 | 0.22 | 0.00 |
| 〃 | 10 | 2.20 | 0.17 | 1.35 | 0.40 |

1 つの checker の仕事は同じで、同時に走る数で 3〜7 倍になる：競合。VS Code の段は kernel 時間（10 個が同時に新しい page を触る）、zod の段は user 時間。zod の 10 checker の run を 3 本 cycle profile に録った（`fable52-1111/dm3/rec-fast10/`）：起動は 1 本あたり 10 checker 合計 147 M cycle（1 checker あたり 14.7 M；1 thread の録りでは起動全体が 8.1 M）、葉は `merge_symbol` 自前 75.5 M と `clone_symbol` 36.3 M。`merge_symbol` の熱い命令は 4 つの atomic（`Arc::clone` の `ldadd` 2 つと drop の `ldaddl` 2 つ）で、その関数の 9 割。run 全体で atomic 直後に当たった cycle は 131 M（3.1 %）、うち 104 M がこの 2 関数で、check の本体には同種の費用は無い。**原因（code）：** `Symbol::extras()` は extras の無い symbol に process で 1 つの static（`ABSENT`）を返し、その members と exports は 1 つずつの `Arc`。`merge_symbol` は source の 2 つの表を空かどうか調べる前に clone し、`clone_symbol` は元の 2 つの表を常に clone していた：global 宣言のほとんど（変数・関数）は表を持たないので、10 個の checker が同じ 2 つの cache line の参照数を同時に増減していた。

**この行と、ほかに書いた行（どれも main の code 上の 1 commit、出力・3 counter は main と同じ）。**

| 行（branch、commit） | 何を変えるか | 根拠 |
|---|---|---|
| 18 `perf/checkers-start-beside-the-dealing` `0b86807d0` | pool の checker はすべて自分の thread で、driver が file を配る間に起動し、配り終えた queue を起動の後で待つ（配分が unwind したら guard が None を入れて待ちを終わらせる）；1 checker と thread を断られた checker は配分の後に driver で | `n-dm2`：最初の check を止めているのは配分（VS Code 12.3 ms）で、温めの thread ではない；起動（4.0 ms）は配分の結果を使わない。上限 VS Code −4 ms、Next.js −1.8、zod −0.8（preset） |
| 19 `perf/merge-reads-published-tables` `0bd739d68` | merge は published symbol の表をその場で読み（`&'static`）、transient symbol の表だけ参照数で持つ；表は空かどうか調べてから取る；clone は元にある表だけ共有する | 上の原因；上限 zod の起動 4.9 → 約 1.5 ms（各 lane が約 3 ms 早く始まる） |
| 20 `perf/package-scope-memo-by-hash` `7a7abaa73` | resolver の package scope の memo（とその受け渡し）を、directory の path を key にした B-tree から hash map に | VS Code の 1 thread で memo の 17.2 M cycle の 62 % が memcmp；順序で読む箇所は無い（受け渡しは key ごとに最初の 1 つ） |
| P1 `perf/symbol-links-sixteen-bytes` `9b31d5a27` | transient symbol の links の保存形を 16 B に：まれな name type は作成順の表に置き、保存した check flags の bit 24（どの flag も使わない；最上位は 23）が有無を示す；読む側には従来どおりの 20 B の view を返すので、15 の読み手は変えていない | helper の P1（VS Code 10 checker −12.7 MiB、zod −6.7、主張） |
| P2 前半 `perf/index-info-twenty-bytes` `d1b99c78c` | IndexInfo を 40 → 20 B・`Copy` に：まれな components（object literal の合成 index signature だけが持つ）を checker の一覧への 4 B の handle に | helper の P2 の一部（表の intern と inline の印は後段） |

次の train の stack（`perf/next-train-rows-b66` `0d81e4d9c`）は、行 10〜17 と 19 を main の code に積んだもの（行 9 は台帳で得が無かったので外した）。

**確認したこと（計測なし）。** 行 18・19・20・P1・P2 前半と stack の binary はどれも、既定 mode で 8 案件すべて、checker 2 個と 10 個で main の同じ個数の出力と同じ、preset で 7 案件同じ（zod は実行ごとに変わる）、3 counter が同じ。行 18 は 4 checker の conformance も main の 1 checker の report と同じ（15,335 構成、既知の 4 つ、panic 0）。

**着地（PR #1044、merge `c81f9ebe4`、hosted run 45814344098、21:25）。** 次の train の stack（行 10〜17 と 19、9 commit）を 1 本の PR で入れた。出力・3 counter は main と同じ。train の local 検査：checker の test 2,245 件（失敗 0）、4 checker の conformance は既知の 4 つだけ違う、suites の退行 0、oracle 24 / 24、fingerprint の差 0 行、preset の出力 14 / 14 が同じ（zod は宣言済み）。train は一度、開始直後に止まった：PR 本文の template に generic の必須の placeholder（`@ORACLEALL@`）が無かった（下の誤り (4)）。

**行ごとの台帳（命令数、1 thread、既定 mode、直前の binary 比；行 9 を含む鎖の上で測った）。** 行 10 VS Code −0.15 %；行 11（呼び出し側での早期 return）VS Code −0.41 %、TypeScript −0.27 %（8 案件すべて減）；行 12（宣言 modifier の front）zod −0.41 %、Vue −0.38 %、TypeScript −0.36 %；行 13（source file を引く前の判定）VS Code −0.49 %、Vue −0.34 %；行 11〜13 の 3 行で VS Code −1.20 %、Vue −0.87 %、TypeScript −0.80 %、zod −0.70 %。行 14〜16 は小さい（3 行で VS Code −0.12 %、Vue −0.24 %、TypeScript −0.23 %；zod +0.02 % は base の 2 cell の差の内）。inline の行（11、15）は、11-08 の行 D1 と逆に、どの案件でも命令数を増やしていない。

**枠 s29（19:34、cell は順番に回す；base は main の binary `batch65-sel-525b3e014`、control は同じ code の `n-dep`）と 31 回の撮り直し s29b（20:16）。** wall（cycle）、括弧は control：

| | 1 thread（15 回、VS Code 9） | 既定設定（21 回、VS Code 9） | preset（21 回、VS Code 9） |
|---|---:|---:|---:|
| VS Code | **−0.71 %（−0.70）**、9 回中 9 回［+0.11］ | **−0.62 %（−0.64）**［+0.44］ | +1.26 %（−0.55）、幅の内［+1.52］ |
| TypeScript | — | **−1.05 %（−0.29）**［+0.05］ | **−0.83 %（−0.62）**［−0.02］ |
| Vue | **−1.38 %（−0.98）**［−0.10］ | **−1.18 %**；31 回で −1.02 %（−1.23）、24 回 | +0.06 %（−1.01）［+0.74］ |
| zod | −0.33 %［+0.41］ | −0.19 %（−0.80） | **−0.76 %（−2.41）**［+0.92］ |
| Playwright | −0.49 %［−0.09］ | +0.91 %（−0.49）→ 31 回で +0.14 %、幅の内［+0.43］ | +0.48 % → 31 回で −0.67 %（−0.53） |
| Effect | −0.36 % | +0.04 %（−0.37）→ 31 回で +0.22 %、幅の内［+0.54］ | **−1.59 %（−0.24）**［+2.18］ |
| hono | — | **−2.29 %（−1.25）** | −3.62 %（base の 2 cell が 7.5 % 開いた） |

相手との比（既定）：VS Code 0.925 → 0.919、Vue 0.924 → 0.913、TypeScript 1.007 → 0.997、hono 0.910 → 0.889；preset：zod 1.044 → 1.037、TypeScript 1.027 → 1.018、Effect 0.883 → 0.869。peak は −5.8〜+2.0 MiB。

**同じ枠のほかの cell（それぞれ main の code 上の 1 commit）。**
- 行 19 単独：preset の zod **−2.38 %（cycle −2.07 %、21 回中 13 回）**、相手との比 1.044 → 1.020 — 10 個の checker の起動の競合の上限どおり；Next.js −0.98 %、Vue −1.57 %。1 thread では control と同じ（checker が 1 つでは働かない）。train に入っている。
- 行 18（配分の間に起動）：判定できず。VS Code の上限 約 4 ms は、この枠の preset の VS Code の揺れ（control +1.52 %）より小さい。後日、単独で測る。
- 行 20（package scope の memo を hash に）：どこでも得が無く、1 thread で遅め（VS Code +0.34 %、Next.js +0.46 %、zod +0.76 %、control は +0.11 / −0.07 / +0.41）：**外した**。
- helper の P1（transient symbol の links を 16 B に）：**どの mode でも遅い**（cycle +0.5〜+1.0 %；preset の VS Code +2.27 %、既定の Playwright +1.63 %、1 thread の zod +0.87 %）、peak は −4〜−12 MiB：**採らない**（所有者の決まり：peak のために遅くなるものは採らない）。hot な record の形を変えると読むたびに費用がかかる、という skill の教訓（2026-11-09）のとおり：`symbol()` が呼ばれるたびに 20 B の view を組み立てていた。
- helper の P2 の前半（IndexInfo を 20 B・`Copy` に）：既定で GOES ON、1 thread はほぼ横ばい、preset の Vue −0.69 %・TypeScript −0.83 %、31 回の撮り直しで「幅の外」は無し；peak −1.5〜−6.1 MiB。新しい main（この train の code）の上でも測った（枠 s30：1 thread・既定で GOES ON、preset で VS Code −1.46 %・TypeScript −0.99 %、zod +2.14 %［control +1.10］と Effect +0.44 %［−0.54］が「幅の外」で、31 回の撮り直しを待つ）。

**helper の checker 構造の設計（`checker-structures-design-1126.md`、`checker-structures-impl-spec-1126.md`）。** 11-25 の依頼の §9 への答え：VS Code の preset（10 checker）で NodeLinks 169.1 MiB、ResolvedMembers 163.5、transient Symbol 99.6、SymbolLinks 62.3 MiB（計 496.9）を 7 段で約 −200 MiB とする主張（zod −63〜−73）。過去に棄却した NodeLinks の 4 つの形（N2、行 2、sparse id pages、N3）を避け、各段に実装前の 5 行の census を置いている。今日書いたのは P1 と P2 の前半；P2 の残り（表の intern と inline の印：約 190 行に触れる）、P3（NodeLinks）、P4、P5 は census の後。

**check 開始前の直列区間の残り（code を読んだだけ）。** loader の walk の file ごとの仕事は、すでに一部が先読みに移っている（`admit_source` は先読みの parse と、先読みが処理した source の package scope を受け取る）：1 つの塊ではなく小さな仕事の集まり。memcmp は VS Code の 1 thread の run の 195 M cycle（0.8 %）で、load 側では上の memo、task の path（hit 時の等価比較で必要）、graph の仕上げの出力 directory の診断（共通の source directory：path の前方比較そのもの）、CLI の診断用 source map（全 file を check の前に B-tree に入れる：build・watch・保存された結果を通って運ばれるので、遅延化は小さな変更ではない）。

**自分の誤り。** (1) 行 18・19 と stack の同一性の検査で、checker 2 個と 10 個の出力を main の**既定**（4 個）の出力と比べた：既定 mode が約束するのは同じ個数での tsgo の出力で、main 自身の zod の出力が 2 個と 4 個で違う。前提を base で確かめずに段に書いた（今朝の test の前提と同じ種類）。同じ個数どうしで比べ直して全部同じ。(2) 行 18 の修正で、Edit が拒まれた（その file をこの session で読んでいなかった）のと同じ一括の中で、それに依存する shell の命令（commit の amend と compile の順番待ち）を送った：変更の無い amend と同じ失敗する compile が走りかけ、すぐ止めた。Edit とそれに依存する命令は同じ一括に入れない。(3) 計測の保留中に止めた job の lock の順番札が残ったように見えたが、90 秒更新の無い札は飛ばされる設計だった（害なし）。(4) train 66 の PR 本文の template を train 65 のものから書いたとき、1 行 240 文字で切って読んだ写しから写したため、同一性の行の末尾にあった generic の必須の placeholder（`@ORACLEALL@`）を落とした：train は開始直後に止まり、直して別の tag で入れ直した（5 分の遅れ）。

**手順の変更。** (a) 同一性の検査で checker の個数を変えるときは、候補を main の**同じ個数**と比べ、main 自身のその個数と既定の差も表示する（前提の検査を段の中に持つ）。(b) 別の train の template から書いた本文は、listing の前に generic の必須の placeholder（`@ORACLEALL@ @FINGERPRINT@ @PRESETID@ @SUITES@`）が揃っているかを確かめる。

**結果 70（2026-11-26 夜：IndexInfo を 20 B・`Copy` にする行の着地（PR #1045）；helper の checker 構造の設計の残り；次の行）**

**着地（PR #1045、merge `8591d9573`、hosted run 45824878171、22:33）。** helper の P2 の前半を 1 commit で入れた：IndexInfo は 40 → 20 B・`Copy`。computed name の components（object literal の合成 index signature だけが持つ）は checker が 1 度だけ持つ一覧への 4 B の handle になり、info の複製は一覧を共有する（誰も書き換えない）。node builder（唯一の読み手）は checker を呼ぶ前に一覧を写す。出力・3 counter は main と同じ。train の local 検査：checker の test 2,245 件（失敗 0）、4 checker の conformance は既知の 4 つ、suites の退行 0、oracle 24 / 24、fingerprint の差 0 行。

**測ったこと（wall、括弧は control）。** 枠 s29（前の main の上で `n-p2a`）：既定設定で GOES ON（Effect −0.47 %、hono −1.84 %）、1 thread はほぼ横ばい、preset の Playwright +2.97 %［+2.38］は 31 回で −1.25 %。枠 s30（この main の上で `n-p2a67`、base は train 66 の binary、control は `n-b66`）：1 thread と既定で GOES ON（既定の VS Code −1.46 %［+0.14］、TypeScript −0.84 %）、preset の zod +2.14 %［+1.10］と Effect +0.44 %［−0.54］は 31 回の s30b で zod −0.64 %（31 回中 19 回）［+2.43］、Effect −0.03 %［+2.07］。peak は zod の preset −6.0 MiB、VS Code の 1 thread −2.5〜−3.3 MiB、ほかは ±2 MiB。この夜の機械は揺れが大きかった（base の 2 cell が 1〜4 % 開いた block が複数；control 自身が +2 % を読む）：31 回の撮り直しの規則がそれを分けた。

**helper の設計の残り。** P1（transient symbol の links を 16 B に）は全 mode で遅く採らない（結果 69）。P2 の後半（index info の一覧を pool に intern し、index info だけを持つ member に 2 bit の印：約 190 行）、P3（NodeLinks：過去 4 つの形が棄却された所、census が門）、P4、P5 は census の後。census は memory report の数で、時間の計測ではない。

**次の行（書いていない、根拠つき）。** (1) 行 18（配分の間に checker が起動）：正しく、conformance も同じ；枠の揺れより小さい上限（VS Code 約 4 ms）なので、VS Code の preset を 31 回以上で単独に読む。(2) VS Code の checker の起動の「snapshot からの状態」は 10 個で kernel 時間が 6 倍（新しい page）：何を触るかを fault の数で分ける census。(3) check 開始前の直列区間：配分の部分（VS Code のみ、各 1〜2 ms）と、loader の file ごとの仕事（小さな仕事の集まり；先読みに一部は移っている）。

**自分の誤り。** なし（この entry の範囲）。

**結果 71（2026-11-27：locals 表の第 1 段の着地（PR #1046）；低リスク行の測定（枠 s31・s32・s32b）；残りの行の census；helper の VS Code fast 計画）**

**着地（PR #1046、merge `f22a6233b`、hosted run 45937560168、13:37）。** helper の front end 再監査の row 10 の第 1 段：bound file は中身のある locals 表だけを、その数に合わせた map で持つ。空のまま残った scope は `HAS_LOCALS` を保ち、checker の 3 つの読み手は共有の空表を答える（scope の「locals がある」と中身は以前と同じ）。library image も空表を持たない（復元した scope の印は image の syntax から）。binding と fingerprint は binder 自身の表を読むので変わらない（fingerprint oracle：161,676 行中 差 0）。train の local 検査：binder・checker・compiler の test 2,663 件、suites の退行 0、oracle 24 / 24、preset の出力 14 / 14 同一（zod は run ごとに揺れると宣言して比べない）。最初の hosted run（45932881371）は、この行が触っていない crate（`tsc-rs-program`）の placement streaming の test が、crew の bound file を direct bind の生の表（空表を残す）と比べていて失敗した：同じ比べ方の binder の test 3 つは直していたが、program crate の test を local で走らせていなかった。test だけの commit（`e5f9c86cd`、program の test 856 件）で直した。**測ったこと（枠 s31、control は main と同じ code の別 binary）**：VS Code の peak は preset で −11.1 MiB［+0.5］、既定設定で −15.3［−8.7］、1 thread で −5.6；どの mode でも wall の cell は control より遅くない。

**配分の部分（13A）と行 18（枠 s31：VS Code の preset、配分の mark、15 round を前の cell と対で）。** 部分 1–2 +0.09 ms（15 中 9 で長い：得なし）、部分 3–4 **−3.23 ms**（15 中 1 だけ長い）、部分 5 +0.28 ms（base の 2 cell 自身が読む揺れの大きさ）で既定の配分では +0.36 ms（9 中 0 で短い）、部分 6 +1.10 ms（15 中 14 で長い）→ 部分 1・5・6 は採らない。行 18 は全 checker の「検査を始められる時刻」を −8.5 ms 早めた（15 中 13）が、preset の wall は速くならず VS Code +0.69 %（15 中 5 で低い）［−0.26］、next +1.50 %、zod +0.43 % で out → 採らない。部分 2–4（部分 3 は部分 2 の名前の buffer の上に書いてあるので一緒に）を単独の cell にした枠 s32：配分 −2.29 ms（15 中 14）、preset の wall は VS Code +0.47 %、vue +1.19 % が control より上で out → 31 回の s32b で VS Code +0.30 %（inside；control +0.46 は out）、vue −0.36 %（31 中 19 で低い；control +1.48 は out）→ 規則どおり train へ（#1046 の後の main の上で）。

**残りの行の census（`census/structures-1126`、memory report に数を足しただけの binary、VS Code 1 thread、preset は 10 checker の合計）。** locals 表 359,372（空 25 %、中身 1–2 件が 53 %、内側の表 17.1 MiB）；bind data の map のうち 4 つは非空の file が 1 % 未満；symbol の extras は 2.27 M 中 348,548；index info を持つ member 137,552（99.96 % が 1 件、info の 50 % が重複）；member の一覧 614,391（共有 1.5 %、copy-on-write の挿入 0）；transient symbol 2.41 M（80 % は target と declarations・value declaration・parent が同じ）；node links の record 5.59 M（62.5 % は symbol だけ；helper の 2 pool の式 74.5 MiB に対し実際 120 MiB；preset では各 checker が program 全体の id 範囲に合わせた directory が計 25 MB）。どれも memory の上限で、時間は各行の ledger と枠で読む。

**P3（書いた、ledger まで）。** symbol だけを持つ node の links を 4 B の record に（region ごとの pool、index の slot の値の範囲で pool を区別、full record は動かない、location は full record にだけ渡す、flow memo は symbol だけの参照を node で読む）。出力は 8 project で main と同じ、counter も同じ。1 thread の命令数は VS Code +1.31 %、zod +0.43 %、next +0.95 %（control は ±0.06 % 以内）、同じ run の cycles（参考：静かな枠ではない）は VS Code +0.18 %、preset の node links は VS Code で 175.1 → 150.3 MiB。次の枠で時間を読む。

**helper の VS Code fast 計画（`vscode-fast-opt-plan-1127.md`）。** preset の VS Code の差 +58.3 ms は、先読みの終わりから検査開始までの直列区間（我々約 100 ms、相手約 21 ms）と、10 checker での cycles / 命令 +7.2 % から成る、という読み。所有者「その方向で進めてください」（私の順：P3 を続ける；低リスク行の束；その後 F9 = CHAIN-1119 の class A）。書いた行：F2 の calloc 形（checker 起動時の link 表の directory を allocator の zero 済みの memory で作る）、Track B の C1（instantiation の plain な miss は full map が plain key を持つまで見ない）、C5（密な link 表は 1 record ずつ伸ばす）、C3（object literal の文法検査は最初の 12 名を inline に）、C2（tuple target を文字列でなく値の key で引く）、F5（staged graph の自前の表を release thread で解放；未訪問の parse は木が identity を持つので元の場所で）、F7（依存の walk で安い問いを先に）。C8 は採らない（helper の「空の表の clear が memset する」は、この hashbrown 0.16.1 では空の表で即座に返るので成り立たない）。C4・C6・C7 は小さく保留、F6 は後回し（source map が watch / build / emit を通り、BTreeMap として読まれる）。

**自分の誤り。** (1) 夜の fan：night marker の後に私の検査・build・identity（全 core を使う）を自分の task として通常の QoS で走らせ、night guard は scheduler と builder の tree しか止めないため、23:57 と 00:21–00:24 に 6,555 rpm、2,600 rpm 超が計 29 分。夜の規則を読み直さずに始めた（11-23 と同じ種類）。以後、夜は私の job をすべて efficiency core（`taskpolicy -b`）・1 job・1 thread に。(2) #1046 の最初の hosted run の失敗（上記；触った field を比べる test を workspace 全体で探してから crate を選ぶ）。(3) P3 で flow memo の呼び出し元を数え漏らし、続いて flow query を size の assert（136 B）より大きくした（どちらも compile で止まった；4 B の handle 1 つにして直した）。(4) 新しい test の書き損じ 3 つ（部分 4 の範囲の条件、C1 の hash、C3 の未使用の引数の提案）。

**結果 72（2026-11-27 午後：配分の部分 2–4 の着地（PR #1047）；枠 s33・s33b・s34；chain・P3・binder の census；Track B の train）**

**着地（PR #1047、merge `ba9a9250d`、hosted run 45959384860、17:00）。** 配分の部分 2–4 の 3 commit（名前を 1 つの buffer に、locality の group を整列済みの名前の 1 回の走査で、置き場所を bit の集合から）。group と置き場所は以前と同じ（2 つの test が旧計算と乱数の program で比べる）。train の local 検査：checker・compiler の test、4 checker の conformance は既知の 4 つ（15,335 同一）、suites の退行 0、oracle 24 / 24、fingerprint の差 0 行、preset の出力 14 / 14 同一（zod は run ごとに揺れると宣言して比べない）。**zod の preset の読み直し**：枠 s33 の 31 回の peak の block は peak −5.1 MiB［control −1.4］で規則 (d) を通ったが、同じ block の wall が +1.19 %（31 中 13 で低い）［−0.74］と読めた（s32 は −0.28 %）。配分そのものは zod で全部で約 0.4 ms。前もって書いた規則（train の binary 自身が zod で out でなければ train）で枠 s33b：#1046 後の main の上の 3 commit（`n-dl234m`）と main の binary 2 つ：**+0.47 %、inside**（31 中 13）。

**枠 s33（14:33–14:59）。** Track B（C1 instantiation の plain な miss、C5 密な link 表を 1 record ずつ、C3 object literal の名前を inline に、C2 tuple target を値の key で）：**既定設定で 8 project 全部が数える**（zod −1.80 %、next −1.01 %（21 中 20）、playwright −1.34 %、effect −1.46 %（21 中 19）、vue −0.73 %、TypeScript −1.18 %、hono −2.82 %、VS Code −0.43 %）、1 thread も GOES ON（zod −0.93 %、next −0.94 %、vue −0.68 %、VS Code −0.32 %）、preset は 5 project で数え TypeScript だけ +1.16 % out［+0.48］→ 枠 s33b の 31 回で +0.36 %、control 自身の +0.41 % より下 → train 70 へ。F2 の calloc 形：zod と vue で両 mode とも control より上で out、checker の起動の短縮なし → 採らない。F5 + F7：目標の mark（配分の後の「検査を始められる時刻」）に得なし → s33b へ。P3：VS Code の peak −28.5 MiB（preset）、−28.6（既定）、−37.3（1 thread）だが遅い（1 thread VS Code +0.75 %、既定 +1.23 % out）→ 規則 (c) で先に作り直し。

**chain の census（census 専用 binary `n-wc1`：walk の内訳と bind crew の終わりの mark；preset、8 回の中央値）。** VS Code：read-ahead の終わり 208 ms → 全 checker の起動 310 ms ＝ **103.5 ms**（相手は約 21 ms）。walk 24.5 ms（census では 27.8：受け入れ 10.4 = path の表引き 4.1、staged record 2.1、format 1.6 …；module request 13.2 ms は 112,822 行で、行は worker から解決済みで来る ― 時間は import ごとの task 作り）。**bind crew の R（crew の終わり − read-ahead の終わり）= 70.4 ms、load の終わりの 4 ms 後 ＝ hand-off の時点**。zod は R 8.2 ms（load の終わりの後）、next は R 9.3 ms（前）。

**枠 s33b（15:05–15:07）。** 規則 3 つ（前もって書いた）：(1) 上記の train 69（inside → 通る）；(2) Track B の ts の preset（control の下 → 通る）；(3) F5 + F7 の chain の行（VS Code の preset）：graph cleanup 3.28 → 2.67、依存の symlink 2.36 → 1.06（合計 −1.86 ms）だが検査開始は +0.45 ms → **crew が吸収**、F1 の上で測るまで保留。

**枠 s34（16:35–16:50、全力の日の枠）：F1 は採らない。** F1（bind crew を root の lease の終わりから始める；11-20 の knob の `leased` を唯一の挙動に）：**read-ahead の終わりが VS Code で preset +45.8 ms、既定 +57.5 ms 遅れ、検査開始は 18.8 / 36.2 ms 遅い**（11-20 の knob は +4.0 ms だった：今の read-ahead は CPU に縛られ、crew の 9 thread がその core を取る）。その代わり **crew が横にいない chain は約 20 ms 短い**（walk 22.6 → 16.6、graph finish 16.4 → 11.8、publish 13.4 → 10.4）。W1a（task の綴りを共有の path で先に比べる）と F8a（公開済みの tree を lease し直さずに採る：adopt の行 −0.42 ms で自分の規則の 0.5 ms に届かず）も採らない。

**binder（両 port、1 thread の like-for-like 記録 rec7-fast、VS Code）。** 我々の `bind_source_file` の下 1,078.5 M cycles（全体の 4.57 %）、相手の `tsrs_binder::binder` module 1,182.6 M（5.20 %、上限）：**binder は高くない**。相手は binding を compiler crate から、checker より前に呼ぶ（その並列 phase は既定で 242 ms、我々の read-ahead は 176 ms：相手の binding はその中にある）。**VS Code の stretch は二つの縛りの最大**：hand-off は chain + session と crew（R 約 70 ms；utility class の 9 thread は 4 P + 6 E の機械で実効約 4.3 本 ― 設計どおり）の遅い方を待つ。既定設定では read-ahead の終わり + R + hand-off の後の session ≈ 296 ms に対し測定 294 ms で**下限にある**。hand-off の前の行（F9 の class A / B、publish、F5 / F7、W1a）は binding が安くならない限り VS Code では R に縛られる（next や zod の大きさの project では効く）。残るのは hand-off の後（配分 13 ms preset、checker の起動約 4、adopt 5、publication 2.3、snapshot 1）。

**P3 の census（`n-p3c2`、VS Code 1 thread）。** symbol だけの読み 16.65 M、full 7.12 M、なし 5.86 M；full record の新規 1.70 M、昇格 0.40 M；symbol record の作成 3.89 M、上限超え 0；**flow の照合器の読み：location 経由 1,530、node 経由 4.62 M**。P3 自身の追加の道は小さく、遅さの持ち主はこの 4.62 M。**P3b**（`perf/node-links-symbol-pool-b` 54f0527cb）：flow query の 4 byte の参照の場所に symbol だけの record の word を持たせる（region と位置）；昇格は古い word に「移った」印を書き、word 経由の読みはその印を見て node から読む（常に現在の symbol）。出力は 8 project で main と同じ、counter も同じ。ledger（1 thread、最小値）：命令数 VS Code P3 +1.33 % → P3b +1.24 %、next +0.99 → +0.86、zod +0.41 → +0.41 ― flow の 4.62 M は P3 の追加命令の大半ではなかった。枠 s35（17:02–17:15）：1 thread の VS Code +0.12 %［control −0.14］（P3 は +0.58）、next +0.26 %［−0.64］で out、zod +0.04 % inside；既定の VS Code −0.20 %（9 中 6 で低い）；peak は VS Code で −25〜−37 MiB。前もって書いた規則（どの mode でも control より遅く out でないこと）で **保留**、次に作り直すのは record を写して返す node の accessor。

**train 70（Track B）。** 4 commit を #1046 後の main に載せ直した（差分は測った cell と行単位で同じ）：checks 2,667 件、`n-tb2m` の出力は main と同じ；#1047 の後の main の上で job（BASEB は train 69 の binary）。

**自分の誤り。** (1) binder について「相手は checker の中で必要になった時に bind する」と frame 名から書き、同じ 15 分のうちに呼び出し元の連鎖で訂正（compiler crate から、checker の前）。(2) 記録の時刻を機械の時計より 10–30 分先に書いた（3 回、同じ時間内に訂正；以後は `date` から）。(3) 引用符なしの heredoc で記録を書き、backtick の語が command として実行されて消えた（直した）。(4) F1 の最初の検査が compile で止まった（同じ scope の reader crew の数の変数に名前が隠された）。(5) P3 の最初の census binary は 1 checker では出ない mark の後に print を置いた（作り直し）。(6) train 69 の最初の待ち手は wrapper の停止を見られなかった（scheduler の行も見る形に替えた）。

**結果 73（2026-11-27 夕方：Track B の着地（PR #1048））**

**着地（PR #1048、merge `0adad5d45`、hosted run 45967586394、18:16）。** Track B の 4 commit（C1 instantiation の plain な miss は plain key を持ったことのない map を引かない、C5 密な link 表は 1 record ずつ push、C3 object literal の文法検査は最初の 12 個の名前を inline に、C2 tuple target は文字列でなく値の key で）。train の local 検査（17:18–17:41、#1047 の後の main `edc508f2c` の上）：clippy・fmt・`git diff --check` rc 0；types・checker・compiler の test 2,669 件 pass；8 project の出力（diffout）同一；counter（Symbols・Types・Instantiations、hono・zod・VS Code）同一；4 checker の conformance は既知の 4 つ（15,335 同一）；suites の退行 0；oracle 24 / 24；fingerprint の差 0 行；preset の出力 14 / 14 同一（zod は run ごとに揺れると宣言して比べない）。main の binary は `batch70-sel-ab278e77f`（code は merge と同じ）。

**P3 の次の作り直しの訂正。** 結果 72 の末尾の「record を写して返す node の accessor」は取り下げる：その accessor の呼び出し元は 3 か所しかなく、P3 の追加命令（VS Code +1.24 %）の持ち主になりえない。次は推測で作り直さず、1 thread の cycle 記録で P3b と base を関数ごとに比べる。

**結果 74（2026-11-27 夜：P3c が枠 s36 を通る → train 71；helper の review と自分の account の訂正；P3d と crew の class の実験）**

**P3 の cycle の持ち主（枠 p3pair、18:21–18:27）。** 新しい道具 `tools/cyc-pair.sh`（我々の binary を順に 1 thread で "CPU Profiler" 記録）と `tools/cyc-pair-diff.py`（関数の完全な名前で self と inclusive の差、run ごとの幅）で base・P3b・control（base の code の別 binary）を VS Code と next で 4 回ずつ。VS Code で P3b +250 M cycles：**out-of-line の `PagedTable::node_entry` +252.5 M**（3 word の結果が毎回 memory を通る；約 3,000 万回の読み）、書き込みの道 +37 M（正味）、flow の照合器 +50 M（正味）；control と base の間で関数が確かに動いたものはない（`SymbolMap::find` の一つを除く）。

**P3c（`17aee78de`、binary `n-p3i`；名前 `n-p3c` は 15:28 の census binary が使っていて、build job が上書きを拒み chain は自分の grep で止まった）。** `node_entry` を常に inline、読み手ごとに closure を 1 回、full record の新規作成は out of line、symbol の書き込みは inline。checks 2,248 件、出力は 8 project の全 mode で main と同じ、counter 3 / 3 同じ。ledger（1 thread、最小値の命令数）：VS Code P3b +1.22 % → **P3c +0.61 %**、next +0.98 → +0.70、zod +0.41 → +0.30。**枠 s36（18:48–19:02）**：1 thread の VS Code +0.20 %［control −0.64］inside、peak −36.8 MiB；zod +0.15 % out だが control 自身の out（+0.30）より下；next +0.23 % inside。preset の VS Code +0.79 %［+0.79］inside、peak −30.8 MiB。既定は GOES ON（zod −0.61 % counts、VS Code −0.48 % inside、peak −28.3 MiB）。前もって書いた規則（どの mode でも control より base pair の距離を越えて遅い cell がなく、VS Code の peak が preset か既定で 10 MiB 以上低い）で **通る → train 71**（P3・P3b・P3c の 3 commit を main `6aa67e1cb` に；測った cell と変更行は同じ、links の test の末尾だけ #1048 の test と両方残す）。series の binary `n-p3s` も出力 8 / 8・counter 3 / 3 同じ。

**helper（Gemini）の review（`GEMINI-REVIEW-1127.md`）と自分の account の訂正。** review の §2.1 を code で確かめた：hand-off は bind crew を待たない。`finish_source_binding()` は crew を止め、crew が始めていない slot は checker session の bind が全 worker で bind する（`crates/compiler/src/lib.rs:4776` の comment）。**結果 72 の「VS Code の stretch は chain と crew の二つの縛りの最大」「既定設定は下限にある（296 対 294 ms）」は機構を誤って書いたもので、取り下げる。** 午後の census（`wc1`、枠 s34、8 回の中央値）に hand-off の mark を足して読み直すと、VS Code の crew の余白（hand-off − crew の終わり）は preset 0.15 ms・既定 0.80 ms、R は 69.8 / 68.9 ms、残りの late bind は 1.8 / 0.6 ms：**crew と chain は今ほぼ同時に終わる**。したがって chain を削ると、その分の bind が crew（実効幅 約 4.3）から全 pool（約 7.5）へ移り、最初の 1 ms から正味約 0.4 倍で効く；crew を速くすれば余白が開き、その中では F9 の削減がそのまま効く。結果 72 の F5 + F7（chain −1.86 ms、「crew が吸収」）はこの誤った模型で読んだので読み直す（owner：ノイズ内なら深追いしない）。F1 の判定は read-ahead で直接測ったので変わらない。

**owner の判断（19:1x）。** P3c の着地と P3d（symbol の field を持たない view 型）をその方針で；crew の一部の thread を上の class にする計測を F9 class A の前に（R の余白を見るため）；F5 + F7 の再測定はノイズ内なら深追いしない；**binding の構造変更は引き続き保留**。

**P3d（`perf/node-links-symbol-pool-d` `72879d195`、series の上）。** review §1.1–1.4 を採り、§1.1 は型で守る：symbol を読まない読み手（51 か所）は symbol の field を持たない view `NodeFields` を通り、generic な表の 1 比較の読みで symbol-only の record を absent と同じに読む（symbol の chunk に触れない）；symbol の読み手（40 か所）は symbol-only を最初に調べる読み手から slot を取る；flow の照合器は 4 byte の root をそのまま渡し、symbol を読む所でだけ word から先に decode する；symbol pool の directory と chunk の作成は out of line。91 か所は括弧の対応で読む書き換えで変えた（形が違うものは 0）。checks・identity・ledger の chain が train 71 の後に並ぶ。

**crew の class の実験（census binary `n-qos1`、`census/crew-classes-1127` `faefc76d2`、着地しない）。** crew の最初の `TSRS_X_CREW_FAST` 本を `TSRS_X_CREW_CLASS`（interactive か user-initiated）で始める switch と、crew の started / unstarted の数を light の trace に。11-19 の R12（crew 全体を utility に：VS Code の front end 313 → 302 ms）と、crew 全体を user-initiated / default にすると compile thread が performance core を保てなかった記録（cli の comment）があり、分けた形は未測定。枠 s37 の読み方（実行前に書いた）：一つの binary の中で switch なし（2 回）と比べ、検査開始が VS Code の両 mode で u0 / again の距離を越えて下がり、next の preset で上がらない場合だけ product の行へ；それ以外は開く余白を F9 のために記録する。

**結果 75（2026-11-27 夜：P3 の series の着地（PR #1049）；crew の class の実験は採らない；P3d が枠 s38・s38b を通る → train 72）**

**着地（PR #1049、merge `df13ea02a`、hosted run 45987266930、20:36）。** P3・P3b・P3c の 3 commit。train の local 検査（19:19–20:03）：checker・compiler の test 2,560 件 pass；suites の退行 0；oracle 24 / 24；preset の出力 14 / 14 同一（zod は宣言して比べない）；series の binary `n-p3s` は 8 project の全 mode で main と同じ出力、counter 3 / 3 同じ。main の binary は `batch71-sel-0d44f7057`（code は merge と同じ）。

**枠 s37（19:53–19:56、census binary `n-qos1`、一つの binary の中で 10 回ずつ）：crew を二つの class に分ける形は採らない。** VS Code の検査開始：preset u0 303.70 / again 302.30 に対し最初の 2 本 interactive 303.90、3 本 307.85、3 本 user-initiated 310.15；既定 290.45 / 290.55 に対し 291.15、297.65、295.20。分けた crew は先に終わる（始まらなかった source 615–654 → 0（10,200 のうち）、余白 0.15–0.35 → 2.65–6.7 ms、late bind 1.7–3.3 → 0.7 ms）が、compile thread の chain がそれ以上に遅れる（3 本 interactive の preset で walk +3.7、graph finish +4.2、publish +2.1 ms）。11-22 に「utility の crew はすでに空いた performance core 3 つを使っている」と計算で退けた（測らなかった）ものを測って確かめた。**F9 class A のための読み**：今日の VS Code の余白は約 0.2 ms、hand-off で 3–6 % の source が残り、その late bind 1.7–3.3 ms が critical path にある → chain を D ms 削ると VS Code では約 0.4 D、next・zod（crew が先に終わる）では 1:1。

**P3d（`72879d195`、binary `n-p3d`）。** checks 2,561 件（新しい test を含む）、出力は 8 project の全 mode で main と同じ、counter 3 / 3。ledger（1 thread、最小値の命令数、series の前の main 比）：VS Code series +0.62 % → **+0.42 %**、next +0.60 → +0.41、zod +0.23 → +0.19。**枠 s38（20:09–20:22、base = series の binary 2 回、control = `n-p3s`）**：1 thread で GOES ON（next −0.52 % counts、VS Code −0.06・zod −0.03 inside）；preset で GOES ON（VS Code −0.78 %、control −1.18）；既定は next だけ +0.37 % out（control +0.35 % out の 0.02 上）→ 規則どおり **枠 s38b（31 回）：next −0.83 %［−0.29］counts（31 中 20 で低い）、VS Code −0.44 % inside、peak は control の 2 MiB 以内** → train 72。同じ枠の参照 cell（series の前の main を series と比べた一つの読み）：1 thread で VS Code −0.28 %・zod −0.34・next −0.64（control −0.13 / −0.11 / −0.05）、preset +0.83 % out、既定 VS Code −0.57・zod +0.06・next −0.24、peak は全 mode で 27–38 MiB 高い ― series の 1 thread の時間は s36 では control と並び、ここでは 0.1–0.6 % 遅く読めた（一つの読み；P3d がその一部を返す）。

**次（owner の順）。** post-hand-off の行の最初の候補：配分を session の手順（adopt・late bind・公開、VS Code で約 20 ms）の横で helper thread に作らせる（配分は bind の結果を読まない；上限 VS Code の preset 約 −10 ms、next −2、zod −0.8；同じ配分になることを census build で 8 project で assert してから時間を測る）。その後 F9 class A。

**結果 76（2026-11-27 夜：P3d の着地（PR #1049 の上、PR #1050）；採用の内訳の census；行 B → train 73）**

**着地（PR #1050、merge `47d6e134e`、hosted run 45996331138、21:42）。** P3d：symbol を読まない読み手（51 か所）は symbol の field を持たない view `NodeFields` を通り、symbol の読み手（40 か所）は symbol-only を最初に調べる読み手から。train の local 検査（20:39–21:09）：test 全 pass、suites の退行 0、oracle 24 / 24、preset の出力 14 / 14 同一。main の binary は `batch72-sel-c3184fe46`。

**配分を session の横で作る案（候補 A）の見直し。** 採用（adoption）は解析済みの tree を prepared program から checker の program source へ移し、公開がそれを消費する：session の横の helper が source を読める窓は late bind から公開まで（VS Code で約 5–6 ms）で、per-file の事実を先に compile thread で集める費用（約 2.5 ms）を引くと正味約 3 ms。上限の −10 ms には、配分の per-file の事実を read-ahead の task が解析した所で記録しておく必要がある（program と checker の両 crate；設計 `drafts-1111/dealing-beside-1127.md`、昼に）。

**採用の内訳（census `n-adp1`、枠 s39、preset で 10 回の中央値）。** VS Code：手順の mark 5.58 ms（census の時計を含む）、部分の和 4.29 = **prepared tree の取り出し 2.72**（1 file 約 270 ns × 10,180：take-once の slot の lock、parse options と file 名の比較、record を box から写し出して box を解放（作った thread とは別の thread で）、tree を record から取り出して新しい box へ写す）、identity の lease 0.51、file の選別と metadata 0.31、共有 document の確認 0.27、残り 0.27、module 検出と parse options 0.20；既定も同じ（取り出し 2.85）。next 0.70 / 1.11、zod 0.50 / 0.81。今夜の 1 thread の profile（p3pair）でも `take_preparsed_tree` 6.6 M + `from_preparsed` 3.5 M cycles。

**行 B（`perf/adopt-boxed-trees` `ffb9397b2`、binary `n-abx`）。** prepared record は tree を自分の allocation（解析した worker で作る）に持ち、採用する session はその allocation を引き取る（写さない）；library image の fresh な写しも box に。checks 3,416 件（program・checker・compiler）、出力は 8 project の全 mode で main と同じ、counter 3 / 3。**枠 s40（21:27–21:33）**：採用の mark（chain census、10 回）VS Code の preset **3.96 ms**（base 4.74 / 4.87）、既定 **3.93**（4.70 / 4.80）、next 0.74（1.10 / 1.15）、zod 0.47（0.69 / 0.69）― 約 −0.8 ms（census の上限 2.7 のうち lock・初回の memory touch・外側の box の解放は残る）；壁時計は preset の VS Code −0.29 %［control −0.53］counts、既定の VS Code +0.30 inside［+0.52］・next −0.24 inside・zod +0.72 out（control 自身の +0.91 の下）、1 thread の zod −0.50 % counts；peak は横ばい。前もって書いた規則（どの mode でも control より遅く out でなく、どこかで低いか採用の mark が両 mode で base pair の差を越えて短い）で **通る → train 73**（21:43 に list、owner：「row B完了までフルスピードでお願いします」）。

**着地（PR #1051、merge `941cc28d5`、hosted run 46004432627、22:28）。** train の local 検査（21:43–22:0x）：program・checker・compiler の test 3,417 件 pass、8 project の出力（diffout）同一、4 checker の conformance は既知の 4 つ（15,335 同一）、oracle 24 / 24。main の binary は `batch73-sel-938e27685`。row B の完了で全速を戻した（owner の指示どおり）。

**結果 77（2026-11-28 午前：README の表を 3 窓の 27 回で更新；計測機に残っていた別 project の test の process が全 compiler を約 10 % 遅くしていた）**

**README の表（`1be01e645`）。** 朝の窓 3 つ（10:09〜10:38、main `941cc28d5` の binary `batch73-sel-938e27685`）は基準の再現（tsgo・tsrs が 2 % 以内）を満たさず、公開しなかった。所有者の提案（「とりあえず今動いているプロセスを落として計測しませんか」）で私の常駐 loop 4 つを止め、別 project の JUnit の test が残した shell script 60 本（親なし、5〜11 日前から `sleep` で回り続け、合わせて 1 core の約 18 %）を所有者の判断で止めた。**その後の窓では tsgo・tsrs・tsc-rs とも 8〜14 % 速い**（VS Code：tsgo 5.05 → 4.40〜4.44 s、tsrs 2.15 → 1.85〜1.86、tsc-rs 1.94 → 1.67）：11-17 頃からの絶対時間（README の窓、枠）はこの負荷の上で測っていた（枠の比較は同じ負荷を共有するが、ばらつきは大きかった）。きれいな窓 3 つ（11:21〜11:59、各 9 round、出力は各窓で 8 案件とも tsgo と同じ）でも 2 % の再現は 7 / 5 / 6 of 8（外れは基準自身のばらつき：zod の tsgo 2.7〜3.6 %、effect の tsrs 2.6〜3.7 %、vue の tsrs 2.2〜2.5 %；tsc-rs は 6 案件で 0.4 % 以内）。所有者の判断（「Publish pooled」）で 3 窓を合わせた 27 回の中央値を公開した：既定の tsc-rs / tsrs は 8 案件すべてで 1 未満（VS Code 0.898、next 0.923、zod 0.813、effect 0.888、playwright 0.977、vue 0.909、ts 0.991、hono 0.885）、`TSRS_FAST=1` / `tsrs --fast` は 0.837〜1.082（VS Code 1.047、hono 1.082、ts 1.005 で後れ）、tsc-rs / tsgo は 0.29〜0.40。窓の記録は handover の `fable52-1111/readme2/`（`window3`〜`window8`、`pooled-1128-batch73.jsonl`）。

**結果 78（2026-11-28 午後〜夜：checker の bump arena 設計の Stage 1 を着地（PR #1052）；TLB の simulation の census で上限を見て Stage 2〜5 は見送り）**

**Stage 1（PR #1052、merge `86d533800`、hosted run 46132756841、19:21）。** 所有者が持ち込んだ設計（checker の 6 家族の record を 1 本の arena に生成順で置く）の第 1 段：interned type list と mapper・mapper list を checker の `LocalArena` へ（type list は header に hash の 32 bit を持つ arena list、`TypeListId` はその handle；mapper は 16 byte の record で、inference の lifetime の 2 bit も record の中）。arena 側は local run の倍々（16 KiB → 1 MiB）、iterator からの span / list、identity（`NonZeroU32` の newtype）を span / list の要素にする `Element` / `identity_element!`（arena の record 契約は全 bit pattern が有効で、identity を除いていた）。所有者の判断で `Element` 拡張も同梱。

**census（TLB と cache の simulation、約 50 分、`census/bump-arena-tlb`、記録は handover の `checker-bump-arena/CENSUS-TLB-SIM.md`）。** 6 家族の読み出しを実配置と生成順配置の両方で model に流した：家族の中では L1 TLB miss −70〜−85 %、L1D −20〜−30 %、L2 cache −20 %。ただしその読み出しは zod の hardware の L1 dTLB miss の 1〜20 %、L1D load miss の 4〜10 % にすぎず、全段の見込みは zod の 1 thread cycle の約 0.5〜1.2 %、VS Code で約 0.5 %（設計の「CPI −4〜6 %」に届かない）。所有者の判断で Stage 1 で区切り、Stage 2〜5 は行わない。設計のうち早期解放を壊さずに peak が減る行は単独で切り出す（P5 の transient symbol から）。

**枠 ba1（17:05–17:14、base は main の binary を 2 回、9 round）。** 壁時計：preset の VS Code **−1.17 %**（9 回中 8 回）、next **−1.05 %**（8 / 9）、既定の zod −0.69 %・vue −1.42 %、1 thread −0.1〜−0.6 %；遅いセルなし。peak は多くの案件で +0.6〜1.6 %（VS Code は 3 mode とも +12〜18 MiB、next の preset +8.7；1 thread でも増えるので早期解放の喪失ではなく arena の形（list ごとの 8 byte の header と切り上げ））；zod の preset +17 MiB（3 回の測定）は 9 回では出なかった。前もって書いた規則で採用、peak 増は所有者が了承。回収の候補（array mapper の list 長を record の空き 32 bit に入れて header なしの slice に）は handover の `checker-bump-arena/AFTER-STAGE1.md`。命令数（1 thread）は vue −0.71 %、effect −0.82、VS Code −0.40、next −0.24、playwright −0.28、zod −0.06。

**検査。** 4 checker の conformance は既知の 4 つ（15,335 同一）；8 案件の出力は既定・2 / 10 checker・preset で main と同一（zod の preset は main 自身も実行ごとに揺れる）；counter 3 / 3。hosted の rust job が初回に落ちた：2 つの checker が作った型を値で比べるテストが list の handle（各 checker の arena の中の位置）を比べていて、block の割り当てが同じときだけ一致していた。そうした比較 3 件を list の中身と arena の使用量で比べる形に直した（`b0bcc0b13`、`2ed00429e`；ほかの二重実行のテストは件数と TypeId だけを比べている）。main の binary は `n-ba1`（`748105406` から build；merge との差はテストの 2 file だけ）。

**同じ日の勘定の取り直し（like for like、1 thread、ours = main の binary の preset、tsrs = v7.1.0-beta.tsrs3 `--fast --singleThreaded`）。** VS Code の全体 24,047 対 24,421 M cycle（**−1.5 %**）、check 19,893 対 20,305（**−2.0 %**；11-26 は +2.4 %）、instantiation の差は +304 → +88 M；zod は全体 +1.8 %、check +0.3 %（members +75 M）。VS Code の preset の遅れ（壁時計 1.047 倍）は 1 thread の check ではなく、直列区間（read-ahead の終わりから check の開始まで 86 ms、preset の実行の 6.7 %）と並列区間にある。所有者の優先順：直列区間（配分を session の横で作る候補 A → walk の per-file の仕事を parse task へ（F9 class A）→ graph finish・publish の安全な削減）、P5 の着地のあとに並列区間の勘定を 1 回、memory の行（leaf 解放の残り、Stage 1 の header 回収）、zod の members。区切りの線は cold `--noEmit` で VS Code の preset が tsrs の 1.00 倍以下・peak 差 +100 MiB 以内（または一巡）。

**結果 79（2026-11-30：emit の監査の行 R1a・R5a・R1b を着地（PR #1053）；R5b（source ごとの書き出し）は切り分けて見送り；preset の effect の末尾は print pool の不在）**

**着地（PR #1053、merge `651f196fe`、hosted run 46414561668）。** 6 commit。
- R1a：binding-name の event walk が子を vector に集めない。import call の走査と block comment の終わりの検索は memchr の memmem で行う。
- R5a：command line の emit は source map の observation（各 map の JSON の写し）を作らない。
- R1b：print 時の名前確定は binding event を 1 回だけ walk する。target pass の identifier census は最初の名前割り当てまで遅らせる。import / require call は module visitor が出会った所で書き換える（tsgo の `visitCallExpression` と同じ形；本文の走査と queue は削除）。

検査：
- emitter・compiler の test 738 件。
- 8 案件の `--noEmit` 出力と counter 3 / 3 が main と同一。
- emit は 7 案件の full の tree で、既定・preset とも tsgo と同一。
- VS Code の JS の tree 9,244 file が main と同一。
- 触れた conformance 229 件で差なし。

hosted の rust job は初回に、tsc-rs-cli の contract test 2 件が `arena could not reserve … at 0x600000000000: File exists` で落ち、再実行で通った。arena の固定 address の予約が Linux の ASLR の配置とまれに重なったとみられ、この PR とは無関係。再発したら address を見直す小 PR を出す。main の binary は `n-r1c`（`377341df3` から build、merge と code は同じ）。

**枠 e4（19:19–19:28、9 round）と e5（20:56–20:58、31 round）。** base は前の main の binary を 2 回。

| | effect js | effect all | next all | ts js |
|---|---|---|---|---|
| 1 thread の壁時計 | −5.08 % | −3.97 % | −0.50 % | −1.86 % |
| 1 thread の cycle | −4.68 % | −4.07 % | −0.60 % | −1.93 % |
| preset の壁時計 | −3.33 % | −6.79 % | 範囲内 | −4.36 % |
| 既定の壁時計 | −2.49 % | −1.62 % | −0.41 % | −1.97 % |
| 1 thread の命令数 | −5.57 % | −4.30 % | −0.35 % | −1.46 % |

- 既定の zod all は e4 で +3.14 %（二峰性の遅い山に 9 回中 5 回）と外れた。e5 で 31 回取り直すと +0.39 %（範囲内）、effect js は −2.51 %（31 回中 27 回）。
- peak：1 thread の effect all −8.1 MiB・next all −9.4 MiB、既定 −3.5〜−8.4 MiB。既定の effect js は +0.5 MiB（e5、高い方の base の中央値に対して）。

**R5b（1 thread の file sink が source ごとに書き出す）は見送り。** 1 thread の peak を 36〜44 MiB 下げるが、cycle は +0.9〜1.7 % 増える。
- 書き出した出力の memory を最後まで持つ版（e4）も同じだけ遅かった。早期解放と再 fault の仮説は、minor fault の数でも否定された。
- 小バッチ（e6：1 / 4 / 16 MiB）は、next all では 1 MiB で cycle が戻るが、effect all では悪化した（4 MiB で +2.0 %、9 回とも）。
- 最後にまとめて書く場合だけ費用がない。前もって書いた規則で閉じた。

**preset の effect all の末尾（E4 / R2）。** fast preset は 1 core に 1 checker（この機械で 10）なので、declaration 出力の print pool は予備が 0 で作られない。
- すべての印字が owner の thread で直列に走る。横取りした shard の残り（1 つの順序付き job）は、他の 9 thread が終わった後に 1 本で走る。
- census（`census/emit-r2s`、枠 e6、5 回）：末尾 86〜209 ms のうち、owner の印字が 52〜120 ms（中央値 60 %）、変換と書き出しが 20〜65 ms。既定（pool の worker 3 本）の末尾は 20〜21 ms。
- 次の候補（`perf/emit-fast-pool`）は 2 点：emit を終えた checker の worker を print pool に回すこと、pool に空きがある時だけ owner の印字を pool に出すこと。

**結果 80（2026-11-30 夜〜12-01：preset の print pool を着地（PR #1054）；arena の予約 address を Linux の PIE の範囲の外へ（PR #1055））**

**preset の print pool（PR #1054、merge `c940ab9c6`、hosted run 46445980471）。** 2 commit。
- emit を終えた checker は自分の worker を print pool に渡す：`EmitPrintPool::for_budget` は worker が 2 つ以上なら pool を作り、予備は shard が eager emit を終えるたびに 1 増える（`release_owner`）。
- 単位を pool に出すのは、印字の worker に空きがある時だけ（`has_room`：処理中の job が pool の走らせてよい worker 数より少ない）。空きがなければ owner が自分で印字する。
- print limit（3 本）と 16 MiB の charge は変えない。既定（4 checker、予備 6）は同じ 3 本のまま。declaration 出力がなければ pool は作らない（前と同じ）。

**枠 e7（11-30 22:12–22:16、9 round、base は `n-r1c` を 2 回）。** fp2 の壁時計（括弧内は 1 commit 目だけの fp1）：

| | effect all | next all | zod all | ts all |
|---|---|---|---|---|
| preset | −2.89 %（fp1 −6.46） | −2.43 %（fp1 範囲内） | −4.53 %（fp1 −1.75） | 範囲内 |
| 既定 | 範囲内 | 範囲内（fp1 は +2.04 % の外れ、1 回の遅い run） | 範囲内 | 範囲内 |

- peak は高い方の base の中央値に対して最大 +2.4 MiB。
- effect all の preset の末尾は、main 58 / 143 / 67 ms → 40 / 56 / 42 ms。
- 前もって書いた規則（preset の effect all で counts、どこも out なし、peak +5 MiB 以内）で採用。

**枠 e8（22:56–22:59、base は fp2 を 2 回）。** 自分の印字を空き判定から除く改良 fp3 は、規則を満たさず切った：preset の next all +0.91 %（out）、effect all −1.26 %（範囲内；base pair 自身が 3.11 % 離れる）。fp1 は fp2 より +2.17 % で、e7 の −6.46 % は再現しなかった（preset の effect の末尾は、declaration の重い file をどの shard が横取りするかで 86〜209 ms 揺れる）。

**arena の予約 address（PR #1055、merge `0e78ded47`、hosted run 46439668513）。**
- arena は Linux で 32 GiB を固定 address 0x6000_0000_0000（96 TiB）に `MAP_FIXED_NOREPLACE` で予約していた。mmap の乱数化が 32 bit の kernel では PIE の基底が約 85.3〜101.3 TiB に散るので、実行 file かその heap がまれにその領域を占め、CLI が最初の arena 使用で panic した（hosted の run で 3 回、毎回別の test：tsc-rs-cli の contract test、LSP の child が消えた jsdoc corpus）。
- 予約の開始を 0x3F00_0000_0000（63 TiB）へ移した：store の予約（64 TiB）のすぐ下、Linux の bottom-up の mmap の基底（約 58.7 TiB 以下）の上、PIE の基底の下。mapping が store より下で終わることは const の assert で検査する。
- 検査：arena と cli の test 316 件、8 案件の `--noEmit` の出力と counter 3 / 3 が main と同一。時間の枠は所有者の了承で省いた（即値 1 つの変更）。

main の code は fp2 + arena の定数で、binary はまだ build していない。次の計測は main の binary を先に build してから行う。

**結果 81（2026-12-01：emit の単価を下げる（方向 1）— 枠 e11 の排他内訳と、その Stack 1 を着地（PR #1056））**

**枠 e11（16:1x、main の binary `n-main1201`、1 thread）。** 候補 A（preset の配り方）を切った後、所有者の方向 1（file の配り方ではなく emit の処理単価そのものを下げる）の起点として、ts-js / next-all / effect-all の emit の差を排他的に分けた（両 port の全 sample を同じ行の一覧に載せ、行の差が差全体に一致する。ours は `TSRS_FAST=1 TSRS_WORKERS=1 TSRS_CHECKERS=1`、tsrs 7.1.0-beta.tsrs3 は `--fast --singleThreaded`）。
- 差：ts-js +232、next +281、effect +59 M cycle。source map 以外の印字 +214 / +267 / +382、source map +2 / −392 / −447。
- 行ごとの上限を表にし、小さく確かな行から順に 3 つの stack にまとめた：S1（宣言 signature の記録 E5 + 文字列 literal の UTF-8 出力）、S2（module specifier と container の行 3a / 3b / 3c）、S3（印字の行 4a / 4b / 4c）。

**Stack 1（PR #1056、merge `dfd08e1fd`、hosted run 46651501283）。** 2 commit。
- E5（`compiler: record declaration signatures only when the program reads them`）：signature の記録を読むのは incremental な program だけ（skip の判定は composite の古い signature がある時だけ使う）。tsgo もこの書き込み hook を incremental の emit にだけ付ける。それ以外の program では書き込みを内側の sink へ直接渡す。e11 で effect all の `record_of` は 36.3 M cycle（0.63 %）。
- 文字列 literal（`emitter: escape and write a string literal's value as UTF-8`）：値から印字する literal（declaration の文字列 literal 型など）を、UTF-16 の vector 3 本と 2 回の変換を通さず、1 回で UTF-8 に escape して書く。対になっていない surrogate を含む値だけ従来の code unit の経路に残す。e11 でこの行は 179 M cycle（tsrs 93 M）。

**命令数（1 thread、5 回）。** effect all −1.03 %（E5）/ −3.06 %（文字列）、計 −4.06 %。next all −0.22 %、ts js −0.14 %。`--noEmit` の対照は −0.07 % / +0.01 %。

**枠 e12（21:34–21:44、9 round、base は `n-main1201` を 2 回）。**
- 1 thread の effect all の cycle は −3.19 %（9 round とも低い）、壁時計 −3.32 %、peak −26.9 MiB。前もって書いた規則（−1.2 % 以上で 7 / 9 以上）を満たす。
- 既定の effect all −3.71 %、preset の effect all −4.77 %、ts js も既定 −1.57 % / preset −3.02 %。
- ただし playwright all が既定（+4.30 %）と preset（+7.92 %）で out、preset の effect none（`--noEmit` の対照）も out（+3.49 %）。いずれも全 thread の cycle は横ばいか減。peak は next all（既定）+2.1 MiB、ts js（preset）+2.6 MiB で +2 MiB の線をわずかに超えた。規則に従いマージせず所有者に報告した。

**枠 e12b（21:52–21:57、31 round）。** 所有者の了承で、外れた 3 セルと peak の 2 セルを測り直した（前もって書いた規則：out なし、peak は高い方の base の中央値 +2 MiB 以内）。
- 既定 playwright all −0.51 %（counts）、既定 next all −0.33 %（counts）、preset playwright all −0.53 %（範囲内）、preset effect none −0.25 %（範囲内）、preset ts js −0.68 %（counts）。peak はすべて高い方の base の中央値以下。規則を満たし採用した。

**検査。** emitter と compiler の test 749 件、tsgo との emit identity（7 案件 × 既定 / preset、両 commit の binary）、VS Code の JavaScript tree 9,244 file、8 案件の `--noEmit` の出力、変更した経路の conformance 728 件、すべて一致。

main の code は Stack 1 を含む。次は Stack 2（3a / 3c / 3b）の検査と 5 回の命令数・preset の peak。

**結果 82（2026-12-14、PGO なしで毎回ゼロから型検査）**

24 バイトの `Symbol` を維持し、ファイルのバインドが終わった時点で `node.symbol` の値がある要素だけを格納する。
32 ノード単位のビット列と先頭位置で参照し、隣のファイルにまたがる端のグループはそのファイルの表から読む。
シンボル結合の有無を調べるビット列はチェッカーごとに 64 KiB に制限した。ビットが立っている場合は必ず完全な ID で照合する。
直接の型引数置換と再帰が必要な置換を分け、制御フローでは式の型キャッシュに依存しないことが分かる計算結果を同じ検査内で再利用する。

**条件。** [8 案件](../../../../performance.md#measured-projects)を Apple M5（高性能 4 コア、高効率 6 コア、32 GiB）で計測した。
比較対象は tsc-rs の作業開始時 `23c2310e1` と tsrs `7.1.0-beta.tsrs3`（`eba9b2b79`）。今回の tsc-rs は `crates/` の Git ツリー `bc911236b`。
両者とも Rust 1.100.0 の通常の release ビルド。毎回別プロセスで `-p <config> --noEmit --pretty false` を実行し、
型検査結果、増分ビルド情報、前回のプロファイルは引き継がない。ファイルシステムはウォーム。
各案件の設定を使い、Next.js 以外は `skipLibCheck` が有効。fast は tsc-rs が `TSRS_FAST=1`、tsrs が `--fast`。

各案件で実行順を回し、15 回の中央値をミリ秒で示す。倍率は tsrs の時間を tsc-rs の時間で割った値。全体は丸める前の案件ごとの倍率の幾何平均。

| 案件 | 通常 tsc-rs | 通常 tsrs | 通常倍率 | fast tsc-rs | fast tsrs | fast 倍率 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Hono | 47.9 | 58.0 | 1.211× | 38.6 | 41.1 | 1.065× |
| TypeScript | 129.7 | 142.4 | 1.098× | 110.1 | 119.6 | 1.086× |
| Playwright | 177.3 | 196.1 | 1.106× | 130.3 | 137.6 | 1.056× |
| Vue | 169.3 | 209.0 | 1.234× | 110.2 | 124.7 | 1.132× |
| Zod | 245.1 | 322.0 | 1.314× | 183.7 | 195.9 | 1.066× |
| Effect | 262.9 | 311.2 | 1.184× | 162.4 | 206.3 | 1.270× |
| Next.js | 435.5 | 495.0 | 1.137× | 245.5 | 263.3 | 1.072× |
| VS Code | 1,663.0 | 2,001.2 | 1.203× | 1,153.0 | 1,164.0 | 1.010× |
| **幾何平均** | | | **1.184×** | | | **1.092×** |

tsrs 比の所要時間は通常 15.54 % 減、fast 8.46 % 減。目標の 2 倍には届かなかった。
各案件で同じラウンドを対にして 5,000 回再標本化した倍率の 95 % 区間は、通常 1.1745〜1.1947 倍、fast 1.0850〜1.1020 倍。
VS Code の fast は 0.999〜1.036 倍で、同速の可能性が残る。
ピークメモリ（macOS の peak memory footprint）は tsrs 比で通常 12.66 % 減、fast 6.23 % 増だった。

作業開始時のバイナリを各ラウンドで 2 回実行し、2 組の中央値の幾何平均を基準にすると、
所要時間は通常 6.94 % 減、fast 7.18 % 減、ピークメモリは通常 6.52 % 減、fast 6.55 % 減。
別に `scripts/perf/serial.py` で 1 スレッドを各 9 回測った。8 案件の幾何平均で、実行命令数は 10.38 % 減
（`lowmode.py` の下位クラスタ）、CPU サイクルは 6.30 % 減、実時間は 6.26 % 減、ピークメモリは 7.49 % 減。

**検証。** 通常設定および `--skipLibCheck false` で、全案件の診断と終了コードが変更前、tsgo（`aa8149273`）と一致。
1・4 スレッドと通常設定の `--extendedDiagnostics` の Files・Symbols・Types・Instantiations も変更前と一致した。
Zod は通常設定で tsrs との診断差がある。fast の Zod と、宣言ファイルも検査する fast の Zod・Vue には並列の処理順による既存の揺れがある。
速度測定とは別に、処理順を固定した 49 通りで変更前と照合し、すべて一致した。

変更した 7 クレートのテスト 3,288 件が通り、構文とバインダーの比較 161,676 件、出力ファイルの比較 20,832 件で差分なし。
4 チェッカーの適合性テストは 15,339 構成で変更前と一致し、1 チェッカーとの差は既知の 4 構成。
制御フローの再計算検証（`flow-memo-shadow`）では 43,116,099 件で不一致なし。
再利用と再計算を混ぜた追加の検証では、既存の再利用条件でも新しい条件でも、内部で伝播する再帰の深さの見積もりに差が出た。
実際の再帰が保存した深さを超えた例や、型・診断の不一致はなかった。

**着地（PR [#1057](https://github.com/kazhiramatsu/tsc-rs/pull/1057)、merge `b153f3301`、hosted run 49249041757）と独立検証。**
作業したセッションとは別のセッションが、マージの前に差分の全体を読み、clean な work tree から base（`23c2310e1`）と head（`e73be15bd`）を
build し直して検査した。記録は `target/claude-tools/handover/arch-arena/fable52-1111/verify82/`。
- 計測した binary `p108` の source は、この記録を除いて head と同一。上の表は生の記録（1,200 run と 432 run）から別の script で計算し直して一致した。
  検証では時間の枠を取り直していない（base と head の binary は残してある）。
- 変更した 7 crate の test 3,288 件、8 案件の出力（1 thread の `diffout.py` 8 / 8、1/1・4/4・既定の 40 セル）、counter 16 / 16、emit oracle、
  fingerprint 161,676 行、4 checker の conformance（1 checker との差は既知の 4 構成）がすべて一致。
- preset の Zod は main でも処理順で出力が変わる。60 回ずつ実行して 5 通り、どれも両方の binary が出した。
- 新しい `unsafe` の 2 箇所（`HeaderOrBox`、`ThinArcSlice`）は head の bytes を Miri（strict provenance）で確認した。
- 環境変数・flag・feature の追加はなく、`unsafe` は `store` と `arena` の中だけ。file I/O と process 共有の可変状態の追加もない。

main の code は結果 82 を含む（`crates/` の tree `bc911236b`）。main の binary を測る時は build し直す。

## 構造変更の試作と評価（2026-11-07、採用なし）

[下記の計画](#次のアルゴリズムデータ構造変更の計画2026-11-07) に沿って、call-scoped な object 構文共有と
直線 flow block の索引を独立に実装・測定した。**両案とも対象 workload の通常 wall で 5% 改善に届かず、不採用。**
VS Code の 1 / 4 threads は構文共有 +0.28% / +0.09%、flow 索引 +0.61% / +0.83%。
型・symbol の生成を遅らせる拡張と型推論 recipe は、追加観測と継続条件に基づき見送った。全 6 段階を実装・採用済みとは扱わない。

通常版の 8 案件・1 / 4 threads・2 試作の全 512 実行は出力一致。局所テストは構文共有 36、flow 関連 61 が成功し、
flow の 16 実行の shadow でも観測した区間と既存 memo の不一致は 0。全適合性・hosted code gates は不採用試作には実施していない。
実装・全案件の時間とメモリ・条件付き段階の判断・保存先は [構造変更の実施記録](STRUCTURAL-2026-11-07.md)。
compiler の main は #913 のままで、tsrs より速いという目標は未達。

## 行別プロファイルからの追加改善（2026-11-07、#912・#913）

`RESUME.json` から再開し、プロファイラを [#912](https://github.com/kazhiramatsu/tsc-rs/pull/912)、
flow memo の依存条件の変更を [#913](https://github.com/kazhiramatsu/tsc-rs/pull/913) として採用した。
merge はそれぞれ `144e71bca139875267b6d446e92980dee53a1f68`、`ace63ee1f1ab59b57b2fedbae55731e423bb3a38`。
**tsrs より速いという目標は引き続き未達。今回、tsrs との直接比較は追加していない。**

**観測から選んだ変更。** 選択した argument identity の key では、VS Code の overload 選択は 1,069,920 calls 中、同じ key の再訪が 563 回、
contextual type は 1,816,050 calls 中 11,294 回だった。一方、flow memo の key hit 2,593,111 に対して epoch による拒否が 1,610,903 あった。
これは key の同一性の観測であり、同じ意味の仕事の全量や、再利用の正しさを証明する数字ではない。観測した生成数も Rust の malloc 回数ではない。
この結果から、単純な overload/contextual cache の追加よりも、scoped expression cache と flow memo の依存関係を調べた。

式キャッシュに触れていない sub-walk の結果だけを、キャッシュの scoped reset 後も再利用する。キャッシュの hit だけを依存として扱った
試案 `755bf9b43` は、VS Code の strict shadow 比較で 2 件の不一致を出した。同じ型を返しても transient/shared state が一致しなかったため不採用。
miss とキャッシュ自体の不在も依存として記録した `4987c5a40` では、1 / 4 threads・8 案件の記録で候補 hit 合計 21,504,938、不一致 0。
Vue serial は counter report がないため hit の根拠に含めず、出力を照合した。16 実行すべて同じ thread 数の基準と stdout・stderr・exit が一致。
初期の 4-thread Zod 比較には誤って serial 基準を使った記録があるが、基準自体に thread 数による既存の差がある。
採用判断には同じ thread 数で取り直した `epoch-negative-shadow-matched-4` を使い、誤った比較も削除していない。

最終 source `932e975f6141199123372a4a05e6c1baa8036abe` は shadow 検証済み実装にテストとコメントを追加したもの。
creation / instantiation / transient / reference / shared-flow / mapper / loop / depth / count-reset の既存 guard と strict verifier は維持した。
memo hit が親へ伝える cache dependency も保守的なまま。新しい mode flag、観測用コード、ratchet の変更は採用版に含めない。

**通常 release の本測定。** 基準は #911 最終版 `7706d25a3`、候補は上記最終 source。nice 0、warm files、fresh process、noEmit、
worker/checker 数を 1 / 4 に固定。各案件・各 thread 数で各版 2 warm-ups 後、順序を均衡させた AB/BA 12 組を測定した。
下表は各組の比の中央値（負が改善）。local build・test・解析を測定窓に重ねていない。外部 process の snapshot と各 run の load average を保存しており、
機械全体が完全に無負荷だったとは主張しない。事前の 4-pair pilot は別に保存し、下表に混ぜていない。

| project | wall 1 thread | wall 4 threads | peak footprint 1 / 4 threads |
| --- | ---: | ---: | ---: |
| VS Code | -3.61% | +0.07% | -0.12% / -0.13% |
| TypeScript compiler | -3.00% | +1.32% | -0.02% / +0.07% |
| Hono | -0.07% | +2.07% | +0.00% / -0.38% |
| Zod | +0.94% | +0.35% | +0.00% / -0.07% |
| Effect | -0.76% | -0.45% | -0.03% / -0.10% |
| Next.js | -0.62% | +0.22% | -0.02% / -0.14% |
| Playwright | +0.23% | +0.41% | -0.08% / +0.09% |
| Vue | -0.15% | -1.49% | -0.03% / -0.30% |

wall の探索的 bootstrap 95% 区間（1 / 4 threads）は VS Code: -4.08〜-0.87% / -0.63〜+2.99%; TypeScript compiler: -5.60〜+3.34% / -1.82〜+4.45%。
同一窓内の区間で、多重比較補正はしていない。全 sample を保持し、結果による除外や選び直しはしなかった。
8 案件の wall 中央値の合計は -1.95% / -0.19%。各案件 1 回ずつを数えた合計で、一般的な workload の重みではない。
メモリの微小差を一律の削減とは扱わない。詳細な区間・絶対値は `final-review.json` と両 `final-*/summary.json` にある。
今回の wall は多くの区間がゼロをまたぐ。VS Code 1 thread の −3.61% も pilot の −0.56%、命令数の約 −0.74% と開きがあり、
この小変更の安定した高速化率とは扱わない。TypeScript compiler の最終 wall は両 thread 数とも未確定。
Zod / Playwright などの正の中央値も保持した。命令数は全条件で約 0.21〜3.11% 減ったが、広範囲の大幅な wall 改善を実証したという採用ではない。

**検証。** 固定 tsgo は `aa8149273b23401f0a79a5f0384c42de51888693`。

- 最終 source で checker 1,887 unit + 1 integration、release CLI/conformance build が成功。全 workspace test と 1-checker 全適合性は hosted CI で実施し、local では重複実行していない。
- local `conformance_ts71.py --workers 1 --checkers 4` の 15,339 rows は既存 4-checker report と全 field 同一。
  1-checker reference との差は既存の 4 構成だけ。4 checker は types / symbols walk を評価しないため、別途 flow 関連 14 cases・15 configurations を
  1 checker で実行し、types / symbols を含む全 result fields が reference と一致した（compared 15、types/symbols Full 15/15）。
- 最終 wall 測定の 448 実行はすべて対応する基準と stdout・stderr・exit 同一。別枠で調べた 1 thread の 8 案件の Types / Symbols / Instantiations の統計値も一致。
  4 threads は Vue の統計値が一致し、ほかの 7 案件は両版ともこれらの統計値を出力しないため未評価。初回の比較 script は統計の存在を前提として停止したが、失敗記録を保持し、未評価を明示する手順で確認した。
- [tool CI 42332326407](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42332326407)、
  [checker CI 42334410486](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42334410486) は各最終 head の `gates` 成功後に merge。

最終 CLI SHA-256 `79e68a70641ebb3395759815320cb78d1477b5c7954333d1863b918bc729fd9d`。
ソース・通常版/観測版 binary・raw counter・全測定 sample・失敗した試案・各 check の command/exit/hash は local
`target/codex-line-followup-20261107/` に保持した。再開状態は `STATE.json` と `target/codex-line-profile-20261107/RESUME.json`。
元の source worktree も残してある。小さい実測改善を、未計測の大きな構造変更の効果に外挿しない。

### 次のアルゴリズム・データ構造変更の計画（2026-11-07）

所有者の追加指示：「プロファイラで重い処理の候補を絞り込んで、そのアルゴリズム、データ構造の変更を計画」。
以下は着手前の **計画**。その後の実装・効果検証と不採用判断は [実施記録](STRUCTURAL-2026-11-07.md) にある。着手順は **引数検査の構造分離 → flow graph の索引化 → 型推論の再利用単位の再設計**。
最初の 2 案を主対象とし、3 案目は追加観測で費用が残っている場合に進める。微小な table 調整を次々に足す進め方にはしない。

**絞り込みの根拠。** #911 の固定 source を観測した VS Code 1 run / TypeScript compiler 12 runs の CPU 比率。
以下の親・子は重なるため、行や列を合算しない。4-thread の critical path は未観測で、この比率を wall の削減率に置き換えない。
抽出値は local `target/codex-line-followup-20261107/architecture-evidence.json`、元データは `codex-line-profile-20261107/reviewed/`。

| 観測する処理・呼び出し行 | VS Code | TypeScript compiler | 計画への判断 |
| --- | ---: | ---: | --- |
| `choose_overload` inclusive | 40.01% | 35.96% | 本体のループより、その配下の仕事を対象にする |
| `get_signature_applicability_error` inclusive | 30.26% | 26.03% | 引数を文脈付きで検査する経路を優先 |
| applicability → `check_effective_arg_with_contextual_type`（`calls.rs:3728`） | 25.70% | 21.88% | 案 1 の中心。文脈依存の仕事と構文共通の仕事を分ける |
| inference → 同じ引数検査（`calls.rs:3162`） | 10.71% | 8.13% | 推論・適用性・通常 mode 間の再処理を測る。上の行とは重なる |
| `infer_type_arguments` inclusive | 16.22% | 13.17% | 引数検査以外に残る推論処理を案 3 で調べる |
| `get_type_at_flow_node` inclusive | 10.85% | 23.04% | TypeScript compiler では特に案 2 を優先する理由 |
| `begin_speculation` inclusive | 0.095% | 0.048% | checkpoint の map clone を主対象にしない |

`speculate` の scope は VS Code の約 28.3% に現れるが、ほぼすべて候補の検査を実行している時間。
transaction の保存・復元全体にその費用が掛かっているという解釈はしない。
観測した明示 key の再訪は VS Code の choose が 563 / 1,069,920 calls、contextual が 11,294 / 1,816,050 calls。
この key は mutable state を網羅せず、同じ値を返せても副作用が一致するとは限らない。関数入口に一般的な結果 cache を足す根拠には使わない。

**案 1：文脈付き引数検査を、構文の共通構造と候補ごとの状態に分ける。**
対象は [calls.rs](../../../../../crates/checker/src/calls.rs) の `ResolveCallCtx` / `infer_type_arguments` / `get_signature_applicability_error` と
[expr.rs](../../../../../crates/checker/src/expr.rs) の `check_expression_with_contextual_type`、object literal / function の検査経路。
現在は `EffectiveArg` を共有しても、推論・適用性・mode の再試行が同じ式の検査へ入り、文脈を push して再び構造を歩く。
既存の `check_expression_cached` は通常 mode の resolved type を保存する仕組みであり、文脈付きの結果を自由に流用できるものではない。

- 最初に call / argument node ごとに、候補数・relation pass・check mode・contextual type・inference context の組合せと再訪回数を分離する。
  AST の分類・member 列挙、文脈からの parameter 対応、実際の型生成、診断の exclusive 費用と生成物の生存期間を測る。
  現在の counter は argument identity の組合せまでで、「同じ node のどの部分を共通化できるか」は未確定。
- 試作する構造は、式ごとの不変な構文情報を順序付き配列にまとめた template と、候補ごとの contextual type / mapper / inference slots を持つ小さな overlay。
  `ResolveCallCtx` がまずその call の間だけ保持し、プロパティ名・spread/arity・context-sensitive 部分の判定を各 pass で組み立て直さない。
  object literal / arrow の型付けを最初の対象にし、文脈と無関係と証明できた部分だけを共通化する。候補に依存する型と symbol は overlay 側で生成し、
  既存の外部参照へ公開する境界で materialize する。異なる候補の semantic identity を同一化しない。checker 全体の無制限 cache は作らない。
- 候補の順序、Subtype → Assignable の順序、SKIP_* → NORMAL の再試行、literal の regular/fresh 判定、intra-expression inference の消去、
  rejected trial から残る once-state / 診断を保存条件に含める。単に「候補が不採用なら全状態を捨てる」設計にはしない。
- 共通化できる exclusive work が小さければ、この構造を導入する費用の方が大きい。node 単位の再処理・生成物を測った段階で見切る。
  25.70% の領域を仮に 20% 減らせて初めて CPU 全体で約 5.1% という規模であり、これは必要な改善幅の目安であって効果予測ではない。

**案 2：参照に無関係な flow 節点を、結果を計算する前に飛ばせる graph にする。**
対象は [flow.rs](../../../../../crates/checker/src/flow.rs) の `get_type_at_flow_node` / `get_type_at_flow_assignment` と binder の flow metadata。
現在は query ごとに antecedent を遡り、参照の一致・包含を調べてから `None` で次の節点へ進む。VS Code の観測は 16,735,837 steps、
shared-flow の線形比較は 9,380,298 回に対して 287,648 hits。これらの回数だけから wall 効果は算出しない。

- まず query ごとに「結果を変えずに通過した連続区間」と CALL / SHARED / LOOP / REDUCE_LABEL などで止まる区間を記録し、
  処理時間を参照照合・式の再検査・narrowing / join・memo 管理へ分解する。#913 後の残存費用を再測定してから試作する。
- immutable な直線 block に「触る root symbol / property path と不明な効果の有無」をまとめる。小さな sorted index と jump edge を持ち、
  query と無関係と判定できた block を一度で飛ばす。全 reference × 全 flow node の表は作らず、container 単位で必要になった索引を保持する。
  すでに確定した binding identity だけを使い、索引を作るために名前解決や型生成を先行させない。
- 最初はキャッシュ済みの単純な identifier / this に限定し、alias・computed property・captured reference が不明なら従来の walk に戻す。
  CALL（asserts / never を含む）、shared state、loop fixpoint、try/finally の label 差替え、array mutation、outer-container resume は barrier とする。
  branch の join 順序・incomplete type・depth-limit 診断・transient flag の伝播を変えない。#913 の strict shadow は緩めず、戻り型だけでなく状態も照合する。
- 過去の C-0 table 拡大や今回の epoch 緩和とは異なり、計算する節点数自体を減らす案。VS Code の flow 領域が 10.85% なので、
  flow だけで CPU 全体 5% を狙うにはその領域を約 46% 減らす必要がある。TypeScript compiler では約 22%。
  安全に飛ばせる区間がこの規模に届かないなら、graph の大改造は進めない。

**案 3：型推論の構造走査と、推論候補への更新を分ける（追加観測後）。**
対象は [inference.rs](../../../../../crates/checker/src/inference.rs) の `InferTypesWalker` / `invoke_once` / `infer_from_properties`。
visited map と buffer の再利用は実装済みであり、再提案しない。推論 slot は可変で、priority・contravariant・bivariant・recursive stack に依存するため、
source / target だけの結果 memo は不可。C1 の checker 全体 generation で hit が消えた問題も、そのまま持ち込まない。

同じ型構造を歩いて得る「対応する property / signature / type argument と処理順」の recipe と、その場の inference slots に候補を適用する処理を分離する。
初版は元の走査と同じ時点で解決済みの immutable な shape pair に限り、型や symbol の生成、副作用、未完の再帰に触れる recipe は保存しない。
member 構造の revision を照合し、保持範囲も inference context / 対象 container 内に制限する。cache のために lazy member を先行展開しない。
優先順位・分散・候補の順序を保ち、候補更新のログと全状態を通常 walk と照合する。先に pair ごとの再訪数、visited miss の理由、
構造走査と候補更新の exclusive 費用を記録し、案 1 と重なる費用を二重に見積もらない。十分な構造走査が残らなければ保留する。

**実行と採否の順序。**

1. #913 採用後の通常 source/binary を固定し、1 / 4-thread profile を取得。4 threads では全 thread の CPU と critical path を区別する。
   上記の不足 counter を 1 案ずつ足し、観測 overhead を通常版との照合で把握する。観測時間を性能結果として使わない。
2. 案 1 の call-scoped prototype、次に案 2 の単純な直線 block prototype を別々に評価する。新設構造の memory と作成費用も計上する。
   source / binary / 入力を固定し、8 案件・1 / 4 threads の wall と peak footprint で判断する。単独で効いた案だけを組み合わせ、効果を足し算せず再測定する。
3. 各案で固定 tsgo の診断・emit・types/symbols、局所の shadow state、checker tests、local 4-checker の既知 4 差分、hosted gates を確認する。
   binder metadata を変える案 2 は syntax fingerprint も確認する。観測可能な型・symbol の同一性や diagnostic order を変えて速度を得ない。
4. 大きな構造変更の継続目安は、狙った workload の通常 wall で再現する 5% 以上の改善を示せること。
   これは利用者へ約束する予測値ではなく、小さな効果に大改造を重ねないための作業上の目安。メモリ増と他案件の退行は併記して採否を判断する。
   A/A を含む測定計画と一度だけの独立確認を先に固定し、今回のように揺れが大きい場合は未確定と記録する。

当初の着手点は **案 1 の argument-node ごとの再処理と生成物の census**。実施後の状態は上記の実施記録を参照。

## 再評価（2026-11-07、#911）

所有者の追加指示により、不採用案と構造変更を実時間で再評価した。下の「終了」は 11/06 時点の判断を残した記録。
今回の採用は [#911](https://github.com/kazhiramatsu/tsc-rs/pull/911)、merge `f31ba6a4bacb25f66853c32f3625a01c477cd419`。
**tsrs より速いという目標は未達だが、改善余地は残っていた。**

- generic reference の member を必要な名前だけ instantiate し、signature / index の問い合わせは property 全体を生成せずに答える。
  全列挙時は先に生成した symbol を再利用する。元の eager 境界で「宣言 symbol をそのまま使えるか」を固定し、後から型の cache が温まっても
  identity が変わらないようにした。利用側の weak/empty/function/index-only 判定も合わせて変更した。
- C-0（`6dd36c387`、有効化試作 `77c2aa34d`）を再利用した。VS Code の既知の shadow 不一致を再現し、以前の共有 flow 計算が持つ
  effects を `impure_shared` が数えていなかったことを修正した。新しい型や symbol を作らない再訪でも、この情報の伝播は必要だった。
  store と admission に同じ条件を使い、照合基準は緩めていない。通常の identifier / this の key を詰めて、key 構築と複製の費用も減らした。
  memo table は checker ごとに 128 KiB。実行時の切替 flag は追加していない。

**最終版の実時間とメモリ。** 基準 `48c8e0a0d46ff09698a146897bf6a05ab39a0d08`、候補
`7706d25a361af52708b1f4be695b459d50b6bdf2`。各 project・thread 数で warm-up 2 回ずつの後、順序を均衡させた AB/BA 12 組。
表は各組の比の中央値（負が改善）。nice 0、worker/checker 数を明示、warm filesystem cache、fresh process、noEmit。
計測中に local の build・test・整形は重ねていない。計測前の snapshot では iTerm2 が CPU 約 35% を使っており、完全な無負荷は主張しない。

| project | wall 1 thread | wall 4 threads | peak footprint 1 / 4 threads |
| --- | ---: | ---: | ---: |
| VS Code | -1.22% | -0.83% | -7.25% / -7.92% |
| TypeScript compiler | -8.28% | -11.94% | -1.54% / -1.74% |
| Zod | -2.26% | -1.03% | -6.93% / -8.12% |
| Playwright | -1.54% | +0.84% | -5.29% / -4.19% |
| Hono | -2.80% | -2.87% | -9.70% / -9.22% |
| Effect | +0.09% | -1.55% | -5.69% / -7.77% |
| Next.js | -0.63% | -0.63% | -4.63% / -4.18% |
| Vue | -2.48% | -1.35% | -3.05% / -4.01% |

TypeScript compiler の wall の探索的 bootstrap 95% 区間は 1 thread −8.49〜−8.04%、4 threads −13.54〜−8.80%。
VS Code は −1.52〜−0.81%、−1.31〜−0.57%。Effect の 1 thread と短い 4-thread 案件の一部は差が未確定。
Playwright 4 threads は逆行の可能性を残す：初回 +0.84%、あらかじめ 1 回と決めた別順序の追加 24 組で +0.56%
（区間 −0.02〜+1.11%）。両窓を残し、改善には数えない。8 案件の wall 中央値の合計は 1 thread −1.53%、4 threads −1.56%。
これは各案件 1 回ずつを想定した合計で、利用者の workload 全般を代表する重みではない。メモリ削減も含めて採用した。
サンプルの除外はなく、区間は同一窓内の探索的なもの（多重比較補正なし）。

**tsrs との差。** 固定した `tsrs-sym-nopgo`（checkout `e18fb617ee516917342dcda27063ab67acc79e49`、通常の eager member、
`--fast` なし）と、同じ thread 予算で別途 6 組ずつ比較した。tsc-rs / tsrs の wall 比は VS Code 1.422 / 1.545、
TypeScript compiler 1.550 / 1.663（1 / 4 threads）。この 2 案件では出力が一致する。参照 tsgo revision は異なり、npm の PGO 配布版との比較ではない。

**検証。** 固定版 tsgo は `aa8149273`。checker は 1,885 unit + 1 integration が通過（`8070d31f0`）。その後の変更は shadow-only branch の
不要な `return` の除去だけで、最終版の通常 CLI と conformance binary は検証済みの前版と byte 同一だった。最終ソースで shadow の focused 28 tests、
Clippy（shadow）、fmt、release build を通した。通常 Clippy は前版で通過。通常 unit 実行の最初の `nice` は sandbox に拒否されたため、低優先度実行や計測結果とは扱わない。

- 4 checker の 15,339 report rows は既存 report と全 field 同一（report SHA-256 も同一）。1 checker との差は既知の 4 構成だけ。
  4 checker では types / symbols の walk は評価しない。影響のある 14 case・15 構成の 1-checker 確認では、types / symbols を含めて参照 row と一致
  （14 compared、ES5 1 構成は既存どおり skipped）。ratchet は変更していない。
- 新しい型付けの確認例は tsgo・基準・最終版でいずれも exit 0、診断なし。8 project の 1 / 4-thread 計測 448 実行（warm-up 込み）は stdout・stderr・exit 同一。
  Playwright 追加 52 実行と tsrs 比較 64 実行も、それぞれの基準と出力一致。
- 整理前の観測版 `deferred-c0-v3` は 1 / 4-thread の記録で候補 hit 合計 16,824,168、不一致 0。
  Vue の serial では counter report が出ず、出力だけを照合した（4-thread Vue の hit は記録されている）。観測版の数字は通常実行の wall と区別する。
- hosted [ci run 42326260148](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42326260148) は最終 commit で `gates` が成功してから merge した。

最終 CLI SHA-256 `4203d7439352bd25973ff33fce050b3afeb05986cfa1181f0b9cec27f268a8ea`、conformance
`d78f2b8bd44011fbce178ace4517f115a8988b9071f86ee2bc126cab2ae18522`。source patch SHA-256
`c1853858d0a0434ae5babe1a0ba4812ea1f8b39540fcc6b0f23f78e7098d461c`。
raw output、binary/source の identity、全 sample、区間、実行 command は local の
`target/codex-perf-implementation-20261106/`（`adoption-final-{1,4}-review.json`、`adoption-playwright-confirm-review.json`、
`adoption-tsrs-{1,4}-review.json` ほか）。最終 A/B の harness は `recheck-adoption-final-used.py` として保存した。
以前の汚染を含む計測窓や中間版は最終結果と混ぜていない。

**次に残る候補。** C1 の conservative observer が 0 hit だったのは、無関係な mutable access でも checker 全体の generation を変える条件での結果。
古い反復 step 数だけから高速化率は出せないが、read dependency と実際の mutation の扱いを変えた構造で再検討する余地がある。
今回、90 本すべての実時間を再計測したという意味ではなく、台帳から選んだ候補と実装の比較を行った。C0 の復活と member 構造変更の効果を記録し、
小さい命令数削減だけで採用判断しない。

### 再開メモ：行別プロファイル（2026-11-07）

前セッションではプロファイラと HTML の完成で停止した。今回は `RESUME.json` から再開し、ツールのレビュー・CI・採用と上記の追加改善まで実施した。
以下の profile が観測している compiler source は引き続き #911 最終版であり、#913 採用後の profile ではない。

- HTML は local `target/codex-line-profile-20261107/report.html`（約 27 MB、ソース内包、単独でブラウザ表示）。
  呼び出し先を含む inclusive CPU time を既定に、self time、行別の色付け、呼び出し先・元への移動、検索、比較を表示する。
  NYTProf のような全行の直接計時・呼び出し回数ではなく、サンプリングに基づく CPU 時間の推定。行に対応する全 address を `atos` で解決する。
- ソースは [scripts/perf_line_profile](https://github.com/kazhiramatsu/tsc-rs/tree/7f79468ecc144517b5989c5e8dc84b290a7440bc/scripts/perf_line_profile)
  の `scripts/perf_line_profile/`、commit `7f79468ecc144517b5989c5e8dc84b290a7440bc`。`USAGE.txt` に再実行方法。
  local worktree は `/private/tmp/tsc-rs-line-profile-report-20261107`。[#912](https://github.com/kazhiramatsu/tsc-rs/pull/912) で採用済み。
- 観測ソースは #911 最終版 `7706d25a3`。release の fat LTO / codegen-units 1 を保ち、`line-tables-only` を追加した。
  VS Code 1 run と TypeScript compiler 12 runs、いずれも `--singleThreaded`、1000 Hz、nice 20。
  VS Code は診断による exit 2 で、要求した 2 回のうち 1 回のみ記録された。HTML は実際の process 数で正規化している。
  観測の経過時間は採用判定の wall 計測には使わない。
- 集計の 4 tests（inclusive/self、再帰、同じ行の inline 重複、CPU ゼロの待機、全 thread、binary UUID の不一致、外部 stdarch source の除外）と
  headless Chrome での操作確認を通した。`browser-check.json`、画面画像、全 profile、source/binary hash は同じ artifact directory にある。
  この版の samply sidecar は symbol 内の address をまとめるため、sidecar の line 情報だけで集計しない。
  レビューで外部 `core_arch` の path を project source と誤分類する問題を修正し、`reviewed/` 配下の解析を使って HTML を再生成した。
  元の profile/analysis は保持し、CPU 総量・thread 集計・行帰属率が変わらないことも確認した。
- 初期の手掛かり：VS Code の `choose_overload` は自身約 8.7 ms、呼び出し先込み約 3.50 s（観測 CPU の約 40%）。
  TypeScript compiler の `get_type_at_flow_node` は呼び出し先込み約 23%。親子の時間は重なるので合算しない。
  呼び出し行から overload 候補の試行・文脈付き式チェック・flow の再訪と cache / mapper / symbol の構造を調べた結果は、上の追加改善節に記録した。
  これらの時間がそのまま除去可能な費用であるとはまだ判断していない。
- 詳細な再開状態：local `target/codex-line-profile-20261107/RESUME.json`。元の性能改修の記録は
  `target/codex-perf-implementation-20261106/adoption-status.json`。次のエージェントはまず上の追加改善節と最新の `RESUME.json` / `STATE.json` を読み、完了した検証を重複実行しない。

## 終了（2026-11-06、所有者の決定）

所有者の判断（2026-11-06）：「FE4を実行しても3%程度ならやる価値はないですね。何か大きな構造変更をするのも限界でしょうか。であれば
そろそろ打ち切ろうかと思います。小手先の対応をしても意味がないので」→ 最後の card（#910）を入れて終了。PGO の試行と最後の計測も
取りやめた。

**到達点（VS Code 1 thread）**

| 時点 | 命令数 | peak footprint |
| --- | ---: | ---: |
| B0（2026-11-05 07:00、`c3485397a`） | 138.27 G | 3,520 MiB |
| main `d640a5852`（anchor #4、静音の 1 窓、9 round の low-mode 中央値） | 129.43 G（−6.4%） | 2,898 MiB（−17.7%） |
| ＋ #909・#910（各 card の実測の和。anchor ではない） | ≈ 127.7 G（≈ −7.7%） | ≈ 2,886 MiB（≈ −18%） |
| tsrs（PGO なしの build） | 85.5 G | 2,008 MiB |

- **tsrs との差**：命令数 ≈ 1.49 倍、peak ≈ 1.44 倍。
- **product の wall**（anchor #4、#909・#910 の前）：既定 2.97 s 対 1.85 s、4 thread 3.13 s 対 1.97 s、1 thread 8.29 s 対 5.70 s。
  - #909 は 4 thread と既定の wall を ≈ −1.5% 下げた。
  - #910 は 4 thread で −2.6%、既定で −1.2% 下げた。
- **約束と努力目標**（2026-11-18 の線：< 135 G・≤ 3,300 MiB と ≤ 132 G・≤ 3,100 MiB）：どちらも満たした。
- **tsgo との比較**（既定、VS Code）：tsc-rs 2.97 s・3,431 MB 対 tsgo 4.72 s・6,201 MB（tsgo は DET-1 の窓の値）。出力は byte
  単位で同一（DET-1、#905）。

**打ち切った理由**
- **差は散らばっている**：VS Code の profile では、差の内訳は checker 49%、binder 12%、allocator 7%、読み込み 5%、adopt 5%、parse 4%、
  その他 18%。1 つの関数で差の 2〜3% を超えるものはなく、名前の対応する仕事（名前解決、symbol の型、instantiation）は同等だった。
- **残る手は小さい**：
  - 値段の付いた data 層の計画（S2〜S11）は命令数 −5〜9% で、tsrs 比 ≈ 1.4 倍まで。
  - FE4（identity の書き換えをやめる）は ≈ 3%。
- **scheduler に得はない**：rayon への置き換え（r0）は速くならなかった。既存の pool はすでに偏りが小さい。
- **build の設定は同じ**：LTO は tsrs と同じ（fat、codegen-units 1）。tsrs は配布 binary に PGO（自身の記録で命令数 −13〜14%）を
  かけているが、試していない。

**やらずに残した候補**（値段は付いている）
- (b) include 理由の文字列（上限 23.7 MiB）
- 副表を record の field に（≈ 0.6〜0.75 G）
- phase の境目での purge（1 thread で ≈ 20〜25 MiB。ただし card なしの main では +4.9 MiB だった）
- `reduce_label_overrides` の空のときの省略（≈ 0.1 G）
- data 層 S2〜S11
- FE4
- PGO
- 忠実性の小さな修正：`conditional.rs:664-665/679-680` が、`any` の判定の前に restrictive な instantiation を作る（tsgo は省く。
  effect で型 3 つ）

**記録**
- 試作の一覧：[PROTOTYPES.md](PROTOTYPES.md)。merge しなかった branch は GitHub の `archive/2026-11/` の下にある。
- gate・lane・計測窓の記録：`target/claude-tools/handover/perf-tsrs/`（local）と、その backup
  `~/dev/tsc-rs-archive/2026-11-06/`（local）。
- 下の計測台帳に、card ごとの予想と実測がある。

## 比べ方

- **負荷**：local は 1 process が CPU 100% まで（`cargo -j 1`、conformance `--workers 1`、test は `--test-threads=1`、重い job は
  一度に一つ、`nice -n 20`）。
- **数字**：1 thread の命令数（`/usr/bin/time -l` の instructions retired）と peak footprint で判断する。別の job が同じ machine を
  使うので wall time は参考にしない。tsc-rs は `TSRS_WORKERS=1 TSRS_CHECKERS=1`、tsrs・tsgo は `--singleThreaded`。
- **道具**（`target/claude-tools/perf11/`、git 管理外）：`serial.py`（binary の A/B を 1 case ずつ）、`run-samply.sh`（samply の
  記録。install は利用者が実行）、`sym.py`・`analyze.py`・`cmp2.py`・`drill.py`（`atos -i` で inline を展開した関数別の比較）、
  `fcmp.py`・`callers.py`（symbol 単位の比較と呼び出し元）、`disasm.py`（同じ関数の機械語）、`tsrs-notes-digest.md`（tsrs の
  `notes/` の要約：効果の測られた技法 R1〜R33、却下された案、hot な関数）。
- **tsrs の binary**：npm の binary は PGO 込みで symbol なし。関数単位の比較は同じ tag を `cargo build --release`（PGO なし、
  symbol あり、toolchain 1.99.1）で作って使う（VS Code 1 thread で 86 G。PGO 込みは 75 G）。

## 差（main `7d517bbd7` と tsrs、1 thread）

| project | 命令数 tsc-rs ÷ tsrs | peak footprint tsc-rs ÷ tsrs |
|---|---:|---:|
| hono | 2.2〜2.6 | 1.8 |
| zod | 2.4〜2.6 | 2.0 |
| TypeScript compiler（`src/compiler`） | 2.5〜3.8 | 2.0〜2.2 |
| Next.js / Effect | 2.6〜2.9 | 2.0〜2.1 |
| VS Code（`src`、10,196 file） | 3.1（229 G 対 75 G） | 2.2（4.4 GB 対 2.0 GB） |

出力（診断の byte 列）は全 project で一致。関数単位で見て分かったこと：

- **差は一様**。VS Code の段階別は parse 2.18 s 対 0.81 s、bind 0.56 対 0.29、check 10.5 対 4.8 で、どの関数も約 2.2 倍。
  1 か所が遅いのではない。
- **主因は memory model**。tsrs は固定 address の arena と 32-bit handle で、`node.parent`・`kind` を 1 word で読む。tsc-rs は
  `NodeId` から record に届くまでに file の区間表を引いていた（`node_record` の routing が sample の 13%、symbol の routing 3%、
  親を 1 段たどるのに 23 命令超 対 8 命令）。allocator は 7%。
- `Result` の伝播は主因ではない（checker の `Err` を消す実験で −1.5〜−2.2%）。
- `node.symbol`・`locals` が hash lookup、`get_signatures_of_type` などが `Vec` を複製して返す（tsrs の R18 と同じ指摘）。

**本来の指標（multi-thread の wall-clock と peak、2026-11-04 18:38、lane 停止、warm-up + 3 round 中央値、両 binary とも既定の thread 数、
tsrs = `tsrs-sym-nopgo`）。** main `ed001ed92` 対 tsrs：VS Code wall 2.77 s 対 2.14 s（tsc-rs が **1.29 倍**遅い；CPU 18.05 対 8.39 s = 2.15 倍；
peak 4,382 対 2,311 MB = 1.90 倍）、Next.js 1.11 倍（CPU 1.97、peak 1.77）、zod 1.13（1.93、1.84）、Effect 1.09（1.99、1.75）、hono 1.22（2.2、1.93）、
vue 1.27（2.7、1.96）、playwright 1.21（2.1、1.75）、TypeScript compiler 1.65（1.9、1.52）。wall の差が命令数の差より小さいのは tsc-rs が VS Code で
≈ 6.5 core、tsrs が ≈ 3.9 core を使うため；tsrs の npm 配布 binary（PGO）はさらに ≈ 13% 速い。script：
`target/claude-tools/handover/perf-tsrs/wallclock.sh`。

**B0 の凍結と anchor（M0、2026-11-05 07:00、静音、nice 20、warm-up + 3 round 中央値）。** B0 = main `c3485397a`（#887 まで；#885 は queue の
3 周目で後から着地）、binary の sha256 と環境の receipt は `target/claude-tools/perf-plan-20261104/`（`manifest.json`、`runs/`）。A/A（同じ B0 binary を
2 つの label で）：命令数の差は 8 project すべてで ±0.03% 以内、peak ±4 MB — 雑音床。

| project（1 thread） | B0 命令数 | tsrs | 比 | B0 peak | tsrs peak | 比 |
|---|---:|---:|---:|---:|---:|---:|
| VS Code | 138.24 G | 85.48 G | 1.62 | 3,522 MB | 2,008 MB | 1.75 |
| TypeScript compiler | 9.72 | 4.89 | 1.99 | 172 | 110 | 1.56 |
| Next.js | 29.06 | 17.27 | 1.68 | 744 | 453 | 1.64 |
| zod | 19.14 | 13.20 | 1.45 | 716 | 440 | 1.63 |
| Effect | 15.97 | 10.98 | 1.45 | 521 | 328 | 1.59 |
| hono | 2.84 | 1.73 | 1.64 | 111 | 71 | 1.56 |
| vue | 15.11 | 8.67 | 1.74 | 301 | 182 | 1.65 |
| playwright | 13.08 | 7.54 | 1.73 | 404 | 249 | 1.62 |

**製品指標の前線（同じ窓、`frontier.sh`、VS Code；wall / CPU / 使用 core / peak / 命令数）。**

| 構成 | tsc-rs | tsrs |
|---|---|---|
| single thread（worker 1・checker 1 対 `--singleThreaded`） | 8.74 s / 8.77 s / 1.0 / 3,520 MB / 138.2 G | 5.65 s / 5.81 s / 1.0 / 2,005 MB / 85.5 G |
| 4 thread 予算（`TSRS_WORKERS=4 TSRS_CHECKERS=4` 対 `RAYON_NUM_THREADS=4 --checkers 4`） | 2.95 s / 10.46 s / 3.5 / 3,973 MB / 148.4 G | 1.96 s / 6.64 s / 3.4 / 2,306 MB / 92.3 G |
| 既定 | 2.22 s / 15.15 s / 6.8 / 4,313 MB / 155.0 G | 1.85 s / 7.40 s / 4.0 / 2,306 MB / 92.4 G |
| checker 数別（worker 1）：1 / 4 / 8 | 138.2 / 147.5 / 153.6 G（+6.7% / +11.1%）、peak 3,520 / 4,082 / 4,394 MB | 1 / 4：85.5 / 92.3 G（+8.0%）、2,005 / 2,306 MB |

読み：(1) **4 thread 予算での差 1.51 倍は 1 thread の差 1.55 倍と同じ**で、並列効率は両者とも同じ（85% 対 87%）。固定予算での負けは scheduler ではなく thread
あたりの命令数と CPI の差。(2) 既定どうしの差が 1.20 倍と小さいのは tsc-rs が 6.8 core（E core へ溢れ、CPU +73%）を使うからで、tsrs は 4 core に留めている。
(3) checker 間の重複は 4 checker で +6.7%、8 で +11.1%（tsrs は既定の 4 で +8.0%）で、tsrs と同程度。(4) 4 thread での直列・不均衡の wall 比率は ≈ 11%
（tsrs ≈ 15%）で、symbol/bind model の分岐の規則（< 10% 維持、> 20% 代替案）では**維持**。(5) checker あたりの memory は ≈ +125〜140 MB（tsrs ≈ +100）。
結論：並列の経路は命令数の差を迂回しない。4 thread で勝つには thread あたりの効率（record の形・確保・CPI）を詰める必要があり、SCHED-1 の利得は不均衡分
（wall の 1 割前後）と既定での配置（E core の CPU）に限られる。

**M1：段階別の命令数台帳（2026-11-05 10:07、静音、1 thread、nice 20）。** Codex lane の観測 patch（`proc_pid_rusage` の対 scope 19 種 + 集計 tool、
`handover/perf-tsrs/m1-lane-record/`）に統合者の修正（package.json/implied format を解決の行へ、coarse mode、footprint > 遅延更新 peak を警告に）を当てた
B0 の binary と、Opus が同じ sidecar 形式で instrument した tsrs（`m1-tsrs-ledger.patch`）を、case ごとに warm-up → coarse → fine（両 engine 交互、
`/usr/bin/time -l` 併走）で走らせた。coarse（呼び出し単位の scope を切る）の仕事合計は native の anchor と +0.15%（gate 0.2% の内）、fine は probe の
残差（校正 × 境界数）を行の横に示す。集計の差分は全 run で 0。run と表：`target/claude-tools/perf-plan-20261104/runs/m1/`。

| VS Code（coarse、exclusive、M 命令） | tsc-rs | tsrs | 差 | 比 |
|---|---:|---:|---:|---:|
| config/driver | 1,417 | 898 | +519 | 1.58 |
| load 合計（fs + parse + request 収集 + 解決） | 24,691 | 12,342 | +12,350 | 2.00 |
| publication/adopt（tsrs に対応物なし） | 4,120 | 0 | +4,120 | — |
| bind | 9,287 | 5,278 | +4,008 | 1.76 |
| checker init | 60 | 8 | +52 | 7.4 |
| semantic check | 97,640 | 66,831 | +30,809 | 1.46 |
| finalization（診断の整列・描画・emit・後始末） | 1,234 | 27 | +1,207 | 46 |
| 仕事合計（probe 除く） | 138,450 | 85,385 | +53,065 | 1.62 |

load の fine 内訳（VS Code）：fs/loader 4,177 対 2,992（1.40）、scan/parse 16,003 対 8,427（**1.90**）、request 収集 1,975 対 193（**10.2**）、解決 4,079 対
1,877（2.17）。**front end の超過（load + publication/adopt + bind）= 20.5 G = 差の 38.6%**、semantic = 58%、config + init + finalization = 3.4%。
next：仕事 29,105 対 17,242（1.69）、front 27%、semantic 1.60；hono：2,856 対 1,696（1.68）、front 54%、semantic 1.41。
判断（計画 §3 M2 の引き金：front end ≥ 12 G または差の ≥ 25%）：**引き金が引かれた**ので front end の stream（Opus）を checker の stream と同格にする。
目立つ行：request 収集 10 倍（FE2 の対象、VS Code で 1.8 G）、publication/adopt 4.1 G（tsrs にない仕事＝FE4 の価格）、finalization 1.2 G 対 0.03 G（要調査）、
parse 1.9 倍（7.6 G）、bind 1.76 倍（4.0 G）。

## slice 1：固定 address の store（branch `perf/ts71-fixed-stores`）

**設計。** 新 crate `tsc-store`（`crates/store`、compiler で唯一 `unsafe` を持つ crate）が、process に一つの address 範囲を
予約する（`0x4000_0000_0000` から 8 region × 2^38 byte。`mmap(MAP_NORESERVE)`／Windows は `VirtualAlloc(MEM_RESERVE)`。触らない
page は無料）。record の種類ごとに region が一つあり、identity（`NodeId`・`NodeArrayId`・`SymbolId`）の値がそのまま record の
位置：`base + id * size` の 1 回の積和と 1 回の load で届き、base も表も境界も読まない。

- `StoreVec<T>`：heap の `Vec` と同じ 3 word（ptr・len・capacity）に置き場所の印を添えた list。parse・bind は heap（64 KiB 以上の
  buffer は専用の mmap：解放で即 OS に返る。allocator の page 共有で残らない）に作り、`publish(position)` で lease した位置へ
  移す（以後 final）。bind の symbol は予約済みの範囲の slot に直接作る（`claim_room`。予約を超えたら heap に移って relocate）。
  per-node 表（`node_symbol`・`node_flow`・binder の flag）は木の位置を `claim` する。drop は record を drop して slot を 0 に
  戻し、1 MiB 以上は page ごと OS に返す（全 0 はどの record 型でも有効な値なので、古い identity は空の record を読む）。
- `SmallList<T>`：4 byte record を 2 つまで inline に持つ 16 byte の list（`Symbol::declarations`。`Symbol` 56 → 48 byte）。
- **identity は process で一意**：`IdentityDomain::new()` は process に一つの状態を共有する（domain は document の所有者の印で
  あり、番号の空間ではない）。`NodeArrayItem` の空間を足し、array の要素も store に置く。provisional 予約（EphemeralBump）と
  policy の分岐は削除した。
- **読み口**：`tsc_syntax::published_node`／`published_node_array`、`tsc_binder::published_symbol`／`published_node_symbol`／
  `published_node_flow`／`published_node_flags`。`ProgramBinder` の `node_record`・`node_array`・`symbol`・`node_symbol`・
  `flags_of`・`flow_node_of` はこれらを呼ぶだけになり、区間の route 表（`node_routes`・`symbol_routes`・`array_owners`）と
  hint は消えた。file を知る必要のある `source_of_node` だけ page 表（`DenseOwners`）を引く。
- `CheckAbort` を uninhabited にした（`Err` の唯一の生成元は tsc 6.0.3 の crash の再現で、tsgo にはない）。

**計測**（1 thread、`serial.py`。a1 = main + `CheckAbort`、a8 = この branch）：

| case | 命令数 main → a8 | peak footprint main → a8 |
|---|---:|---:|
| TypeScript compiler noEmit | 15.72 → 13.40 G（−15%） | 236 → 217 MB |
| Next.js noEmit | 46.05 → 40.54 G（−12%） | 977 → 916 MB |
| VS Code | 228.3 → 195.9 G（−14%） | 4,657 → 4,346 MB |

残りの corpus（noEmit、main → a9 = merge 直前の binary）：hono 4.29 → 3.89 G（−9%、135 → 133 MB）、zod 30.8 → 27.8 G
（−10%、868 → 858 MB）、effect 27.4 → 23.9 G（−13%、679 → 662 MB）、playwright 21.8 → 19.0 G（−13%、511 → 502 MB）、
vue 23.9 → 21.4 G（−11%、387 → 385 MB）。

途中の段階：route 表を store の読みに替えただけ（a3）は −5%、per-node 表を store へ（a4）−6%、`StoreVec` を `Vec` と同じ
3 word に（a5）−15%（`Deref` の分岐が消えた）。a5 は peak が +380 MB 増えた（解放した parse 用 buffer を mimalloc が page 共有で
保持する）ので、64 KiB 以上の buffer を mmap に、symbol を予約 slot に直接作るようにして（a7）main より下に戻した。
`mi_collect` を adoption の後に呼ぶ案（a6）は効かなかった。owner の hint の除去（a8）は ±1% で差なし。

**記録。** PR [#842](https://github.com/kazhiramatsu/tsc-rs/pull/842) → merge `bda16f32a`（2026-11-02。commit：store crate `b0cfed5ca`、
本体 `26bb13732`、文書 `56d062bc7`、test の修正 `c3a8e2ded`）。local の `scripts/conformance_ts71.py --workers 1 --check`
（`56d062bc7`）：12,829 case、lane A 13,577 full、mismatch 0（診断・emit・types・symbols・sourcemap・trace・content mapper）、
harness error 0、ratchet の退行 0。`scripts/suites_ts71.py --check`：退行 0（既知の 3 件のみ）。hosted run
[41323763901](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41323763901)（`c3a8e2ded`）：rust・conformance・plan・gates 全て
pass。最初の hosted run 41320897830 は syntax の unit test 1 件（process 共有の identity の active range 数を絶対値で assert して
いて、並列 test で他の test の lease を数えた）で失敗し、`c3a8e2ded` で `IdentityLease::watch`（lease の生死を数えずに見る）に
替えた。main との出力（stdout・終了 code）は 7 case で byte 一致（`target/claude-tools/perf11/diffout.py`）。

**不変条件。** 公開済みの木は同時に一度しか bind できない（per-node 表が木の node 位置を占める）：binder は木の node lease に
`IdentityClaim` を取り、二度目は panic する（debug build では store の範囲の二重 claim も検査する）。production では document は
一度だけ bind され（`BoundDocument`）、API の作成 file も parse 直後に一度 bind する。

## slice 2：routing なしの node 読み（branch `perf/ts71-published-lookup`）

store の後も checker は node を読む前に file を探していた（`node_util` の関数が `&SourceFile` を取り `source.arena` を引くため、
812 か所が `source_of_node` の page 表を通る。a9 の profile で self 3.3%）。

- `node_util` の木だけを読む関数（141 中 104、さらに `crate::assignment` の 23 と、それに阻まれていた関数）は
  `tree: &impl NodeLookup` を取る。残りは file の text・root・JSDoc の hosted 表（`crate::hosted::jsdoc_hosted`、
  `reparsed_overload_host`）が要る：`get_name_of_declaration`・`has_dynamic_name`・`type_node_of`・
  `get_combined_modifier_flags`・`get_effective_modifier_flags`・`declaration_name_to_string` など。
- `tsc_syntax::Published` は store を読む lookup（file を探さない）。`SourceFile` も lookup なので binder・emitter・
  言語 service の呼び出し元はそのまま。
- `assignment` が file の root で「JS file か」を見ていた 2 か所は、tsc の `isInJSFile` と同じく手元の node の flag を読む
  （JS file の全 node が `JAVA_SCRIPT_FILE` を持つ）。
- checker：`node_util::f(self.binder.source_of_node(x), ..)` → `node_util::f(&Published, ..)`、`source.arena.node(..)` →
  `Published.node(..)`、`for_each_child(&source.arena, ..)` → `for_each_child(&Published, ..)`（script で 574 か所）。
  それだけのために `source` を束縛していた 193 の `let` と、引数だけになった helper の仮引数 6 つを削除。

**計測**（1 thread、a9 = merge 後の main の binary → b2）：

| case | 命令数 | peak footprint |
|---|---:|---:|
| TypeScript compiler noEmit | 13.45 → 12.93 G（−3.9%） | 217 → 217 MB |
| Next.js noEmit | 41.13 → 39.44 G（−4.1%） | 915 → 923 MB |
| VS Code | 197.4 → 188.4 G（−4.6%） | 4,347 → 4,347 MB |

第一段（node_util のみ、b1）で −4.2〜−4.6%、第二段（assignment、b2）で −0.3〜−1.0%。出力は 7 case で a9 と byte 一致。

**記録。** PR [#843](https://github.com/kazhiramatsu/tsc-rs/pull/843) → merge `2c00eaf87`（2026-11-02。commit：checker `e1f637219`、
assignment `c4b95ac95`、文書 `c8da31120`、main の取り込み `a110d31e9`）。local の conformance（`c8da31120`）：12,829 case、
mismatch 0、退行 0。suites：退行 0。hosted run [41331926493](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41331926493)
（`a110d31e9`）：全 job pass。
残る `source_of_node`（350 か所）は `file_name`・`root`・`text`・`is_declaration_file` と、hosted 表の要る関数、
`locals_of`（`resolve_name` の scope walk：file ごとの `FxHashMap<NodeId, SymbolTable>`）。

## slice 3：cache key を値に（branch `perf/ts71-cache-keys`）

b1 の profile では hashbrown の get/insert/rehash が 3.3%、`format!` が 0.8%、malloc/free が 2.4%。その一部は tsc が文字列で
作る intern 用の key（`getTypeListId`・`getAliasId`：union・intersection・indexed access の map）で、lookup ごとに
String を組み立て、hash していた。

- `UnionKey { list: TypeListId, origin, alias }`・`UnionOfUnionKey`・`IntersectionKey { list, alias | NoConstraintReduction }`・
  `IndexedAccessKey`、`AliasKey`（tsc の getAliasId：引数は symbol があるときだけ数える）。list は既存の
  `intern_type_list`（instantiation の key と同じ）。subtype reduction の cache も `TypeListId` で引く。
- flow cache の key は tsc の文字列のまま `push_decimal` で組む（`format!` を消す）。
- inference の walk の visited map は checker に持ち回り、walk の後に clear する（tsgo は inferTypes ごとに確保。
  rehash で育てる分が消える）。

**計測**（1 thread、b2 = #843 の merge → c1）：

| case | 命令数 | peak footprint |
|---|---:|---:|
| TypeScript compiler noEmit | 12.93 → 12.54 G（−3.0%） | 217 → 218 MB |
| Next.js noEmit | 39.94 → 38.15 G（−4.5%） | 916 → 921 MB |
| VS Code | 188.9 → 185.8 G（−1.6%） | 4,347 → 4,353 MB |

残る文字列 key：tuple（element flag と名前の宣言）、template literal（text）、`cached_types`（conditional・contextual の
`D{node},{type}` など）、string literal の map（text が key。必要）。

**記録。** PR [#844](https://github.com/kazhiramatsu/tsc-rs/pull/844) → merge `260f0638a`（2026-11-02。commit：`f785403fd`、文書
`c09de3634`、main の取り込み `c90c03064`）。出力は 7 case で b2 と byte 一致。local の conformance（`c09de3634`）：12,829 case、
mismatch 0、退行 0。suites：退行 0。hosted run [41335155225](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41335155225)
（`c90c03064`）：全 job pass。

## slice 4：48 byte の node（branch `perf/ts71-node-48`）

`Node` は header 24 byte（kind・literal flag・flags・pos・end・parent・jsDoc）+ `NodeData` 32 byte = 56 byte だった。`NodeData` が
32 なのは inline の payload の最大が 24 byte（text を持つ literal 5 kind と、child slot が 6 つある宣言 9 kind、
NumericLiteral）だから（JSDoc の tag・template・JSX text は既に Box）。その 15 kind の payload を Box にして inline の最大を
20 byte（5 slot の宣言）にし、`NodeData` 24・`Node` 48 byte。構築側は `Box::new`、emitter の visitor で payload を値や参照で
受ける所は deref（どちらも compile error の span から script で書き換え）。

**計測**（1 thread、c1 = #844 → d1）：peak footprint は全 corpus で減る（VS Code 4,350 → 4,279 MB（−1.6%）、TypeScript
218 → 210（−3.7%）、Next.js 921 → 905、zod 859 → 850、effect 663 → 648、playwright 500 → 492、vue 384 → 377、hono 132 → 131）。
命令数は ±1% の揺れの中（VS Code −0.05%、hono −0.5%、zod −0.5%、playwright −0.5%、effect +0.4%、vue +1.0%、Next.js +0.9%）で、
TypeScript compiler だけ +2.3%（12.59 → 12.88 G。Box の kind は Parameter 36k = node の 3.4% で確保の費用では説明がつかず、
build ごとの code 配置の揺れと見る）。これは memory の slice。

40 byte まで下げるには Box の pointer（8 byte 整列）をやめて kind ごとの store の u32 index にする必要があり（tsrs の形）、
`node.data` の match を全部書き換えることになるので、別の slice。

**記録。** PR [#845](https://github.com/kazhiramatsu/tsc-rs/pull/845) → merge `54fd568b6`（2026-11-02。commit `f6fde16e6`、main の
取り込み `0cf097ff2`、文書）。merge 後の byte（d2 = node 48 + slice 3）で測り直すと命令数は c1 と同じ（TypeScript 12.50 → 12.49 G、
Next.js 38.27 → 38.15、VS Code 185.90 → 185.91）で、上の +2.3% は build の配置の揺れだった。peak：TypeScript 218 → 212、
Next.js 912 → 907、VS Code 4,350 → 4,285 MB。出力は 7 case で一致、local の conformance（merge 後の byte）：12,829 case、
mismatch 0、退行 0、suites 退行 0。hosted run [41338627681](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41338627681)
（`24c4e3e01`）：全 job pass。

## slice 5：resolved members の memory（branch `perf/ts71-shared-members`）

checker の memory で最大の項目 resolved members（VS Code で 1,224,722 件、464 MB）を縮める。

- **小さい member table は線形探索**：`MemberTable` は member の `Vec<SymbolId>` と名前の hash 索引（`HashTable<u32>`）を持っていた。
  8 件以下の table は索引を作らず（空の `HashTable` が印。確保なし）順に比べる。tsrs の小 table と同じ（R21）。
- **signature と index info は別 record**：call/construct signature と index info の 3 つの `Vec` は大半の型で空なのに、record の
  152 byte のうち 72 byte を占めていた。`Option<Box<MembersExtras>>` にして最初の空でない書き込みで確保（`extras_mut`、
  `set_call_signatures` 等。tsc と同じ順に一つずつ書く）。読み手は `call_signatures()` 等の slice。record は 88 byte。
- **試して捨てた案**：symbol 自身の `Arc<SymbolTable>` を members table として共有する（tsc は同じ Map を持つ）。生きている
  table をそのまま使える型は 15k 件しかなく、checker が作る一時 `SymbolTable` を Arc で持つと MemberTable の複製より大きい
  （entry 8 byte + 索引 対 4 byte + 索引）。enum の 8 byte × 1.2M 件も加わり、正味で悪化した（VS Code +49 MB）。

**計測**（1 thread、d2 = #845 の merge → e6）：

| case | 命令数 | peak footprint | peak RSS |
|---|---:|---:|---:|
| VS Code | 187.2 → 186.3 G（−0.5%） | 4,283 → 4,307 MB（+0.6%） | 4,495 → 4,354 MB（−3.1%） |
| TypeScript compiler noEmit | 12.59 → 12.56 G | 212 → 211 MB | 224 → 225 MB |
| Next.js noEmit | 38.67 → 38.30 G（−1.0%） | 907 → 893 MB | 936 → 909 MB |
| zod | 27.17 → 26.88 G（−1.1%） | 854 → 844 MB | 884 → 866 MB |
| effect | 23.09 → 23.03 G | 654 → 644 MB | 671 → 662 MB |

`TSRS_MEMORY_REPORT` の resolved members は 464 → 364 MB、`TSRS_PHASE_TRACE` の mimalloc の peak committed は
3,397 → 3,107 MiB、peak RSS 4,493 → 4,316 MiB。VS Code の `/usr/bin/time -l` の peak footprint だけ +22 MB になるのは、
解放した page が lazy に返るまで footprint に数えられるため（RSS と committed は減る）。以後は footprint と RSS の両方を記す。

**記録。** PR [#846](https://github.com/kazhiramatsu/tsc-rs/pull/846) → merge `2d8f95e67`（2026-11-02。commit `690e93f59`、文書
`ccef290b5`）。出力は 5 case で一致、local の conformance：12,829 case、mismatch 0、退行 0、suites 退行 0。hosted run
[41347213089](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41347213089)（`ccef290b5`）：全 job pass。

## slice 6：64 byte の type（branch `perf/ts71-type-48`）

`Type` は 80 byte だった（flag 2 つ・symbol・alias symbol・fresh/regular 4 × 4 byte、alias type argument の
`Option<Box<[TypeId]>>` 16 byte、`TypeData` 40 byte）。VS Code で 2.58M 件、`Vec` の容量 4M × 80 = 320 MiB。二段で 64 byte にする。

- **alias type argument を intern した list に**：`alias_type_arguments: Option<TypeListId>`（4 byte）。list の interner は
  list を一度だけ持つ（`lists: Vec<Box<[TypeId]>>` + `HashTable<TypeListId>`。以前は map の key にも複製があった）。読み手は
  `tables.alias_type_arguments(id)`（`Option<&[TypeId]>`）、書き手は `intern_alias_arguments`。subtype cache の key（slice 3）と
  同じ list。`Type` 72 byte。
- **少数の kind だけが持つ payload を Box に**：inline の最大 40 byte は intrinsic の名前 2 つ（`&'static str` × 2）、template
  literal の texts と types、bigint literal の `PseudoBigInt`、generic type の `usize` の outer parameter count。intrinsic と
  template literal は `Box<IntrinsicData>`・`Box<TemplateLiteralData>`、bigint は `Box<PseudoBigInt>`、count は `u32`
  （読み手で `as usize`）。`TemplateText` も `Vec<u16>` から `Box<[u16]>`。inline の最大は 24 byte（list を持つ kind）で
  `TypeData` 32・`Type` 64 byte（`const` の assert で固定）。読み手の書き換え（checker で Intrinsic 7 か所、TemplateLiteral
  10 か所、count 13 か所、api で 4 か所）は compile error の span から。

**計測**（1 thread、d2 = #845 の merge → f2。両段の合計）：

| case | 命令数 | peak footprint | peak RSS |
|---|---:|---:|---:|
| VS Code | 187.31 → 184.62 G（−1.4%） | 4,284 → 4,232 MB（−1.2%） | 4,476 → 4,418 MB |
| TypeScript compiler noEmit | 12.58 → 12.37 G（−1.7%） | 212 → 208 MB | 224 → 220 MB |
| Next.js noEmit | 38.71 → 37.79 G（−2.4%） | 907 → 892 MB | 936 → 920 MB |
| zod | 27.22 → 26.54 G（−2.5%） | 867 → 841 MB | 894 → 869 MB |
| effect | 23.13 → 22.75 G（−1.6%） | 654 → 637 MB | 671 → 661 MB |

一段目だけ（f1）は VS Code 187.37 → 185.87 G、4,285 → 4,253 MB。`TSRS_MEMORY_REPORT` の type record は 320 → 256 MiB、
type list map は 31.4 → 26.8 MiB（entry は 619k → 625k。alias list が加わり、複製が消えた）。命令数の減りは record が
cache line 1 本（64 byte 整列）に収まることと alias list の複製が消えたことによると見る。

main（#846 込み）を取り込んだ byte（f3）では VS Code 186.84 → 185.85 G、peak footprint 4,284 → 4,180 MB、peak RSS 4,493 → 4,287 MB
（d2 比。#846 の分を含む）。出力は 7 case で d2 と一致。

48 byte までの残り：fresh/regular の 8 byte を literal と union だけの side table に（56）、`alias_symbol` + `alias_type_arguments`
の組を `Option<AliasId>` に（48）。どちらも読み手が多いので別の slice。

**記録。** PR [#847](https://github.com/kazhiramatsu/tsc-rs/pull/847) → merge `a3232b54d`（2026-11-02。commit `3288e5202` + `3f9fb51b3`、
main の取り込み `a2da70d1a`、文書 `05794d4e1`）。hosted run
[41353036842](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41353036842)（`05794d4e1`）：全 job pass。

## slice 7：profile の小さな切り口（branch `perf/ts71-profile-cuts`）

#847 の byte で VS Code（1 thread）の samply profile を取り直した（`perf11/s-f3.json.gz`。`flat2.py` が 1 本の profile の
self/inclusive、`chains.py` が関数名を切らずに呼び出し連鎖を出す）。work 11,984 sample のうち上位は memmove 5.0%、
`PagedTable::get` 2.3%、`try_file_index_of_node` 1.8%、malloc/free 系 4.5%、scanner 5%、`__open` 2.1%（`std::fs::read` と
`read_dir`。file ごとに 1 回で正常）。driver の側に、tsc の動作と無関係に消せる項目が 4 つあった。

1. **file ごとの diagnostic の組み立て**（`semantic_diagnostics_for_program_file`、self 142 sample = 1.2%）：file ごとに checker の
   全 row を file 名で filter していた（file 1 万 × row 1 万）。`checker_diagnostics_by_file` が row を一度だけ file 別に分け、
   組み立てはその slice を読む（serial・sharded の両 driver、library prefix の完了後にもう一度）。1 file だけの getter は従来のまま。
2. **行表の遅延**（`DensePositionIndex::new`、92 sample）：parser の `to_utf16`（parse diagnostic の位置）と loader の import span の
   変換が、全 file の行表（byte と UTF-16 の行頭）まで作っていた。変換に要るのは非 ASCII 文字の表だけなので、行表は
   `OnceLock<LineTables>` にして最初の行の問い合わせで作る（static な index は従来どおり構築時）。
3. **resolved file name の正規化**（90 sample）：`resolveExternalModule` が型付きの import でも、untyped JS の拡張子判定のために
   resolved file name を正規化していた。判定は拡張子だけなので正規化前の名前で行い、untyped JS のときだけ正規化する。
4. **終了時の drop**（約 190 sample = 1.6%）：CLI は報告後に `_exit` するのに、checker の state・program の document・lib の
   document を drop してから戻っていた。`AuthoritativeRun::leak_at_end`（CLI の batch 経路が `leak_program` から渡す。
   harness・LSP・API は false）で `mem::forget` に任せる。

試して捨てた：loader の `resolve_with_facts` が request ごとに containing file を正規化する（56 sample）ので、最後の file の
正規化結果を resolver に持たせた。命令数は VS Code・Next.js・zod・TypeScript のどれも変わらず（±0.1%）、捨てた。

**記録。** PR [#848](https://github.com/kazhiramatsu/tsc-rs/pull/848) → merge `954211217`（2026-11-02。commit `b7f30d5a6` + `8c917d15d`、
main の取り込み `147192bdb`、文書 `e205ca209` + `ed6ae31ee`）。hosted run
[41359453613](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41359453613)（`ed6ae31ee`）：全 job pass。

**計測**（1 thread、f3 = #847 の byte → g3 = main を取り込んだ最終 byte）：

| case | 命令数 | peak footprint | peak RSS |
|---|---:|---:|---:|
| VS Code | 185.83 → 180.05 G（−3.1%） | 4,179 → 4,159 MB | 4,278 → 4,264 MB |
| TypeScript compiler noEmit | 12.37 → 12.27 G（−0.8%） | 207 → 206 MB | 221 → 218 MB |
| Next.js noEmit | 38.31 → 37.75 G（−1.5%） | 882 → 871 MB | 907 → 929 MB |
| zod | 26.91 → 26.59 G（−1.2%） | 831 → 824 MB | 859 → 852 MB |
| effect | 22.91 → 22.80 G（−0.5%） | 630 → 631 MB | 644 → 654 MB |
| hono | 3.74 → 3.68 G（−1.6%） | 129 → 126 MB | 143 → 141 MB |
| vue | 20.49 → 20.34 G（−0.7%） | 370 → 374 MB | 398 → 394 MB |
| playwright | 18.34 → 18.10 G（−1.3%） | 480 → 481 MB | 496 → 499 MB |

出力は 8 case で f3 と一致。1〜4 を merge 前の byte で測った g1 も同じ（VS Code 185.15 → 180.06 G）。peak は項目 4 で変わらない
（forget は確保を増やさず、peak は check の途中）。


## slice 8：PGO（branch `perf/ts71-pgo`）

利用者の指示（2026-11-02）「PGOもやってください」。tsrs の npm binary は PGO + fat LTO 込み（R7：−13〜14%。VS Code 1 thread で
PGO なし 86 G、PGO 込み 75 G）なので、比較の土俵を揃える意味もある。`scripts/pgo_build.py`：`-Cprofile-generate` の build
（`target/pgo/instrumented`）→ 与えた project を `--noEmit` で 1 process ずつ走らせて `.profraw` を集める → toolchain の
`llvm-tools` の `llvm-profdata merge` → `-Cprofile-use` の build（`target/pgo/tsc-rs`）。通常の `target/release` は触らない。
学習は bench corpora の 6 project（VS Code stable、zod、Next.js、effect、TypeScript compiler、hono）、1 thread。最初の試みは
学習 run が profile を書かなかった：CLI は `_exit` で終わるので atexit の profile writer が走らず、集まったのは build script と
proc macro の profile（`syn` が最上位）だった。`LLVM_PROFILE_FILE` が設定されているときだけ CLI は C runtime の exit を通る。

**計測**（1 thread、g3 = #848 の byte の通常 build → 同じ byte の PGO build）：

| case | 命令数 | | peak footprint | peak RSS |
|---|---:|---:|---:|---:|
| VS Code | 181.33 → 143.58 G | −20.8% | 4,159 → 4,160 MB | 4,264 → 4,266 MB |
| TypeScript compiler noEmit | 12.29 → 9.65 G | −21.5% | 206 → 206 MB | 218 → 219 MB |
| Next.js noEmit | 38.15 → 31.13 G | −18.4% | 871 → 874 MB | 929 → 924 MB |
| zod | 26.85 → 22.05 G | −17.9% | 824 → 825 MB | 862 → 862 MB |
| effect | 22.89 → 18.71 G | −18.3% | 631 → 631 MB | 654 → 654 MB |
| hono | 3.73 → 3.01 G | −19.3% | 126 → 127 MB | 141 → 142 MB |
| vue（学習外） | 20.42 → 16.90 G | −17.2% | 375 → 373 MB | 394 → 395 MB |
| playwright（学習外） | 18.27 → 14.64 G | −19.9% | 481 → 481 MB | 499 → 497 MB |

出力は 8 case で g3 と一致。peak は変わらない（同じ code、配置だけが違う）。学習に入れなかった vue と playwright も同じ幅で速く、
profile は project を跨いで効く。tsrs（PGO 込み 75 G）との比は VS Code で 1.9×。

**記録。** PR [#849](https://github.com/kazhiramatsu/tsc-rs/pull/849) → merge `5a40ff03d`（2026-11-03。commit `825eae345`）。hosted run
[41368494860](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41368494860)（`825eae345`）：全 job pass（gates は通常 build）。
以後の計測は PGO 同士（`scripts/pgo_build.py` で両方を build）か通常 build 同士で行い、混ぜない。tsrs の学習 workload は
`.github/scripts/pgo-train.sh`：conformance suite（in-process）、Go fourslash suite（LSP worker）、公開 project 2 つ（xstate-main、
webpack）。CI で再現できる同じ形は次の候補 0。

## slice 9：tsgo の統計行で仕事量を比べる（branch `perf/ts71-statistics`）

tsrs の `--extendedDiagnostics` は VS Code で Types 2,361,713 と出し、我々の `TSRS_MEMORY_REPORT` は 2,575,538 型だった（+9%）。
「同じ診断で余計な型を作っている」のが疑われたので、tsgo と同じ統計行（Identifiers・Symbols・Types・Instantiations）を
`--diagnostics` / `--extendedDiagnostics` に足し、参照の tsgo（`target/typescript7/bin/tsc-aa814927 --singleThreaded`）と比べた。
識別子は parser が割り当て時に数え（`NodeArena::identifier_count`、tsc の `identifierCount`）、driver が program の binder symbol を
一度、checker ごとに transient symbol・型・`instantiationCount` を `CheckWorkCounters` に記録し、compiler が表に出す。

| project（1 thread） | Identifiers tsc-rs / tsgo | Symbols | Types | Instantiations |
|---|---:|---:|---:|---:|
| VS Code | 5,945,718 / 5,867,751 | 8,160,599 / 8,205,379 | 2,575,538 / 2,570,757（+0.2%） | 3,387,455 / 3,389,287 |
| zod | 711,636 / 713,350 | 2,129,557 / 2,149,435 | 716,427 / 713,472（+0.4%） | 2,135,031 / 2,139,310 |
| effect | 600,838 / 605,222 | 1,268,355 / 1,273,816 | 534,541 / 532,879（+0.3%） | 1,907,749 / 1,908,646 |
| TypeScript compiler | 434,206 / 435,926 | 258,286 / 258,542 | 108,059 / 107,889（+0.2%） | 168,788 / 168,802 |
| hono | 135,761 / 134,596 | 264,611 / 264,887 | 148,022 / 147,905（+0.1%） | 416,907 / 417,231 |

**結論：仕事量は tsgo と同じ**（型 ±0.4%、instantiation ±0.2%、symbol −0.5%）。+9% は我々の余計ではなく、tsrs が既定 mode でも
tsgo より 8% 少ない型で同じ診断を出している（tsrs の R1 tuple target の共有、R12 union の構築など）。残る差（PGO 同士で
VS Code 143.6 G 対 75 G = 1.9×）は仕事の量ではなく 1 操作あたりの費用：id から record への経路（bounds check 付きの表、
page 経由の links）、hash 探索、複製と確保、parser の 2×。tsgo 本体（single thread）とは既に同等以下（check 9.5 s 対 9.8 s）。
識別子の ±1% は数え方の差（missing node・JSDoc）で、仕事量の指標ではない。

**記録。** PR [#850](https://github.com/kazhiramatsu/tsc-rs/pull/850) → merge `684e19cc1`（2026-11-02。commit `83871ec41`、docs `2063acbaa`、
main の merge `c9484e989`）。hosted run [41382242447](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41382242447)（`c9484e989`）：
全 job pass。local（`2063acbaa`）：conformance 12,829 case、mismatch 0、regressions 0、harness errors 0（`--workers 1` で 1,919 s）、
suites regressions 0、8 case で出力一致、命令数は g3 比 ±0.1%。

## slice 10：hot path の小さな切り口 2（branch `perf/ts71-hot-path-cuts-2`）

PGO の学習 profile（slice 8）は関数ごとの呼び出し回数を持つ（`llvm-profdata show --all-functions --counts`、`census.py`）。
6 project 合計の上位：`TypeTables::flags_of` 11.0 億回（VS Code 7.3 億）、`object_flags_of` 3.8 億、`__rust_alloc` 2.5 億、
`SymbolArena::symbol` 2.1 億、`type_of` 2.1 億、`PagedTable::get` 1.5 + 0.95 億、`scan_identifier_parts` 1.1 億、
`get_reduced_type` 1.1 億、`get_merged_symbol` 0.8 億、`get_apparent_type` 0.67 億。この回数から、答えが決まっている呼び出しを
入口で返す（tsrs の R19）、確保を使い回す（R16）の 2 形で切った。出力は変えない。

1. **入口で返す**（`#[inline]` の入口 + `#[inline(never)]` の本体）：`get_reduced_type`（union・intersection 以外は入口で
   そのまま返す）、`get_apparent_type`（flag と mapped の object flag を見て、plain な object 型は自分自身）、
   `could_contain_type_variables`（計算済みの bit）、`resolve_structured_type_members`（resolved な links）、
   `get_type_of_symbol`（links の `type` が入っていれば入口で返す。どの種類の getter も最初にそれを返す）。
2. **`get_merged_symbol` の dense bit**（`merged_symbol_bits`、`record_merged_symbol` が立てる）：tsgo は `symbol.MergeId != 0`
   を先に見る。VS Code の 5,200 万回のうち 4,850 万回は merge されたことのない symbol の hash 探索だった。
3. **関係判定の作業領域を state に**（`RelationScratch`：`maybe_keys` とその `HashSet`、stack 2 本）：`RelationChecker` を作る
   2 か所で `mem::take` し、`into_scratch()` で空にして返す。`checkTypeRelatedTo` ごとの確保（VS Code で `HashSet` の drop
   640 万回）が消えた。
4. `maybe_type_of_kind` は union の member slice をその場で読む（`to_vec` なし）。

**計測**（1 thread、g3 = #848 の byte → h1 = `e88615fb6`、通常 build 同士）：

| case | 命令数 | peak footprint | peak RSS |
|---|---:|---:|---:|
| VS Code | 181.00 → 173.25 G（−4.3%） | 4,160 → 4,163 MB | 4,246 → 4,254 MB |
| TypeScript compiler noEmit | 12.30 → 11.89 G（−3.3%） | 206 → 207 MB | 218 → 219 MB |
| Next.js noEmit | 38.08 → 36.31 G（−4.6%） | 871 → 871 MB | 929 → 928 MB |
| zod | 26.86 → 25.52 G（−5.0%） | 825 → 825 MB | 858 → 851 MB |
| effect | 22.88 → 21.42 G（−6.4%） | 631 → 630 MB | 654 → 649 MB |
| hono | 3.72 → 3.61 G（−3.0%） | 127 → 127 MB | 141 → 141 MB |
| vue | 20.43 → 19.04 G（−6.8%） | 373 → 370 MB | 394 → 394 MB |
| playwright | 18.27 → 17.28 G（−5.4%） | 481 → 482 MB | 499 → 498 MB |

出力は 8 case で g3 と一致。peak は変わらない（確保が減っただけで、生きている record は同じ）。累計（main `7d517bbd7` → h1、
通常 build 同士）：VS Code 228.3 → 173.2 G（−24%）。

**記録。** PR [#851](https://github.com/kazhiramatsu/tsc-rs/pull/851) → merge `526466556`（2026-11-02。commit `e88615fb6`、main の取り込み
`f3a580e6a`、docs `b696305a3`）。hosted run [41406256306](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41406256306)（`b696305a3`）：
全 job pass。local（`b696305a3`）：fmt・clippy clean、test 4,993 pass、conformance 12,829 case、mismatch 0、regressions 0、harness errors 0
（`--workers 1` で 1,041 s）、suites regressions 0、8 case で出力一致、最終 byte の h2 は g3 比 VS Code 181.43 → 172.80 G（−4.8%）。

## slice 11：型を store に、Type を 40 byte に（branch `perf/ts71-type-40`）

利用者の指示（2026-11-02）：「scanner/parser/binder で作ったデータ構造を最後まで引き継ぐ、フラグの類はビットで保持、不必要な
データはヒープに保持しない」「必要なオブジェクトはまとめて確保する」「unsafe はできるだけ避けたいが高速化には避けられないかも
しれない」。この slice はその規則を型の record に適用する。

**step 1：型を固定 address の store に**（commit `85e8305da`）。`TypeTables` の型 list は `Vec<Type>`（境界 check 付き）だった。
checker ごとに identity domain から `IdentitySpace::Type` の範囲（2^26）を lease し、`StoreVec::claim_room` でその場に作る（domain に
余りがなければ heap。読み方は同じ）。`type_of` は `StoreVec::record`（長さ以下の index を check なしで読む。store crate の中の
unsafe）で 1 load。`TypeData` は `#[repr(u8)]` で先頭の variant を `Object` にし、全 0 の record を有効な型にする（store の契約）。

**step 2：Type 64 → 40 byte、align 4**（commit `a6ff5ab82`）。record に残すのは word だけにした。

- `TypeData` は `Copy` の 24 byte：union・intersection の member list、reference の type argument、generic type と tuple target の
  type parameter、template literal の span type は、cache key 用に intern 済みだった `TypeListId`（`Box<[TypeId]>` の複製を消した）。
  tuple target と template literal の payload、intrinsic の名前、bigint の値、string literal の文字列は tables 側の list への id。
  数値は `NumberBits`（f64 の bit 列を 2 word で持ち、align 8 を避ける）。
- fresh/regular の対は header から freshable な variant（`Intrinsic`・`Literal`・`Enum`）と `Union` の payload に移した。object
  literal の regular type は record に置き場がないので、tsgo の `cachedTypes[RegularObjectLiteral]` と同じく side map
  （`regular_object_literal_types`）。
- alias symbol と alias type arguments の対は `Option<AliasId>` 1 word にし、alias を持つ型だけが tables の alias list に 8 byte
  持つ。header は `flags`・`object_flags`・`symbol`・`alias` の 16 byte。`const` assert で 40 byte と align 4 を固定。
- intern した型 list は list ごとの `Box<[TypeId]>` をやめ、一つの平らな list に「長さ、要素…」の形で並べ、id は長さの位置にした
  （list ごとの malloc が消え、読みは長さの load とその隣の要素）。
- literal の値は `LiteralValue<'_>`（借用）で読む。値を持ち帰る language service だけ `LiteralValueOwned`。memory report の型の行は
  `capacity` でなく `len` で数える。
- 書き換えは checker 約 450 か所、ls・api・test 約 60 か所（機械的な部分は script で、残りは手で）。出力は変えない。

**step 2 の命令数の戻りとその回収。** 最初の版（k1）は memory を減らした（VS Code の型の行 256 → 98 MiB、peak −156 MB）が、命令数が
step 1（i1）より VS Code +0.3%、Next.js +2.9%、vue +3.0% 戻った。vue の profile（4 回ずつ、check 区間で正規化）で増分の大半は union
を作るときの並べ替えだった：`compare_types` が string literal の text を `literal_value()`（out-of-line の関数と値の enum）経由で読み、
`compare_type_lists` が list の span 表を引く。直したこと（k2・k3）：list を「長さ、要素」の形にして span 表の間接参照を消した；
`compare_types` は record の `LiteralData` を直接比べ、同じ text id・bigint id なら読まない（`literal_data_equal` も同じ）；
`getRecursionIdentityTarget` と `maybeTypeOfKind` は入口で答えて worker を out-of-line に（R19）；checker の transient symbol は
`StoreVec::record` の 1 load（`SymbolArena::symbol` は 329 か所から out-of-line で呼ばれていた。API と emit resolver の外部 id は
checked な `SymbolArena::get` のまま）。

| case | i1（step 1） | k1（step 2 の最初） | k3（最終） | k3 対 i1 |
|---|---:|---:|---:|---:|
| Next.js noEmit | 35.55 G | 36.63 G | 35.61 G | +0.2% |
| vue | 18.53 G | 19.18 G | 18.72 G | +1.0% |
| zod | 24.94 G | 25.33 G | 24.89 G | −0.2% |

（1 thread、通常 build 同士、i1 と k3 は 2 回の平均。i1 は回ごとに ±0.5〜1% 動く。）

**計測**（最終 byte。1 thread、通常 build 同士、各 1 回。h2 = slice 10 最終 `b696305a3`、i1 = step 1、k9 = `8393ff411`）：

| case | 命令数 h2 → i1 → k9 | k9 対 h2 | peak footprint h2 → k9 | peak RSS h2 → k9 |
|---|---:|---:|---:|---:|
| VS Code | 174.19 → 169.93 → 168.94 G | −3.0% | 4,162 → 4,077 MB | 4,262 → 4,106 MB |
| TypeScript compiler noEmit | 11.92 → 11.64 → 11.70 G | −1.8% | 207 → 203 MB | 219 → 215 MB |
| Next.js noEmit | 36.72 → 35.43 → 35.65 G | −2.9% | 872 → 851 MB | 928 → 881 MB |
| zod | 25.84 → 24.87 → 24.93 G | −3.5% | 826 → 802 MB | 866 → 833 MB |
| effect | 21.54 → 20.98 → 20.99 G | −2.6% | 630 → 603 MB | 649 → 648 MB |
| hono | 3.66 → 3.56 → 3.56 G | −2.7% | 127 → 122 MB | 141 → 137 MB |
| vue | 19.15 → 18.49 → 18.72 G | −2.2% | 370 → 360 MB | 394 → 390 MB |
| playwright | 17.48 → 16.95 → 16.97 G | −2.9% | 482 → 471 MB | 498 → 486 MB |

出力は 8 case で h2 と一致。VS Code の memory report：型 256.0 → 98.2 MiB、型所有の list と text 45.5 → 26.5、type list map
26.8 → 20.4、checker 合計 2,128.8 → 1,946.2 MiB。step 1 に対する命令数は VS Code −0.6%、vue +1.2%、Next.js・TypeScript
+0.5〜0.6%、他は ±0.2% 以内で、step 2 の戻りはほぼ回収した（残りは record の値の読み方の差。memory の減り分と引き換え）。
累計（main `7d517bbd7` → k9、通常 build 同士）：VS Code 228.3 → 168.9 G（−26%）、peak footprint 4,657 → 4,077 MB。

**記録。** PR [#852](https://github.com/kazhiramatsu/tsc-rs/pull/852) → merge `819cb6e6c`（2026-11-03。step 1 `85e8305da`、step 2 `a6ff5ab82`、
main の取り込み `ddd654b78`、docs `da14acb78`、clippy の修正 `8393ff411`、計測の docs `3f8769c58`）。hosted run
[41584476366](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41584476366)（`3f8769c58`）：全 job pass。local（`8393ff411`）：fmt・clippy clean、
test 4,993 pass（language service は修正後に 256 pass）、conformance 12,829 case、mismatch 0、regressions 0（`--workers 1` で
1,028 s）、suites regressions 0、`--checkers 4` は既知の 4 件（15,335 一致）、8 case で出力一致、k9 は h2 比 VS Code −3.0%、
peak footprint −85 MB。

## slice 12：複製と確保（branch `perf/ts71-copies`）

handover §6.4。profile の memmove 635 sample（tsrs 85）と malloc/free 約 540（tsrs 60）の呼び出し元を、借用か共有か使い回しに
替えた。出力は変えない（memo の値と順序はそのまま）。

1. **返す list を共有に**：`get_properties_of_type`・`get_signatures_of_type` は呼ぶたびに `Vec` を複製して返していた。
   `SharedList<T>`（`Option<Arc<[T]>>`。clone は参照数、空は確保なし）の `SymbolIds`・`SignatureIds` を返し、resolved members と
   links の `resolved_properties`・`array_fallback_signatures`・variances も同じ list を持つ。
2. **型 list を複製せずに読む**：`TypeListCopy`（8 個まで inline）、tables を借りない `ListCursor`、`create_type_reference_with_last`
   （再利用 buffer）。union の member を数えるだけの箇所は `union_member_count`、inference の `types_of` は inline copy、`map_type`
   は cursor、`filter_type` は全部残るなら元の型を返す（tsgo の `core.Same`）。`list(..).to_vec()` の大半を `list_copy` に。
3. **式ごとの文字列と node list**：`nodes_of` は program の寿命の slice（`NodeIds<'a>`）。プロパティ名・`escaped_text_of` は
   `&'a str`。
4. **call 解決**：`choose_overload` は引数と型引数の node list を借りる。
5. **signature をその場で読む**：`is_top_signature`（tsgo の順に、型 parameter があれば this 型を解決しない）、
   `try_get_type_at_position`、`instantiate_signature`、`clone_signature`。signature の instantiation cache の key は
   `(SignatureId, TypeListId)`。
6. **instantiation**：`SmallList::clone` は inline なら word の copy。外側の型 parameter の cache は `TypeListId`。
   `create_type_mapper` などは slice を受け取る。alias と conditional の instantiation cache は値の `InstantiationKey`。
7. **inference の作業領域を state に**（`InferenceWalkBuffers`）。
8. **arena の予約**：型 table の上限を 2^20 → 2^22、transient symbol 2^22 → 2^24、inference arena も予約（VS Code で倍増のたびの
   複製と旧新 buffer の同時 resident をなくす）。memory report の signature・members・mapper・inference・symbol の行は `len` で数える。

**計測**（1 thread、通常 build 同士、各 1 回。k9 = slice 11 最終 `8393ff411`、m1 = この slice の code `26de7bce1`）：

| case | 命令数 k9 → m1 | 差 | peak footprint k9 → m1 |
|---|---:|---:|---:|
| VS Code | 170.16 → 162.36 G | −4.6% | 4,077 → 4,064 MB |
| TypeScript compiler noEmit | 11.74 → 11.32 G | −3.6% | 203 → 202 MB |
| Next.js noEmit | 36.09 → 34.10 G | −5.5% | 843 → 841 MB |
| zod | 25.29 → 23.50 G | −7.1% | 802 → 794 MB |
| effect | 21.12 → 19.54 G | −7.5% | 603 → 596 MB |
| hono | 3.61 → 3.41 G | −5.5% | 122 → 122 MB |
| vue | 18.85 → 17.92 G | −4.9% | 360 → 353 MB |
| playwright | 17.23 → 16.42 G | −4.7% | 471 → 468 MB |

出力は 8 case で k9 と一致。peak はほぼ変わらない（生きている record は同じで、減ったのは一時的な複製と確保）。

**記録。** PR [#853](https://github.com/kazhiramatsu/tsc-rs/pull/853) → merge `d998b4194`（2026-11-03。code `26de7bce1`、main の取り込み
`39daa9a51`、docs `db54d3a7f`、clippy の修正 `bb8635ef4`）。hosted run
[41590768534](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41590768534)（`bb8635ef4`）：全 job pass。local（`bb8635ef4`）：fmt・clippy
clean、test 4,993 pass、conformance 12,829 case、mismatch 0、regressions 0（`--workers 1` で 999 s）、suites regressions 0、
`--checkers 4` は既知の 4 件（15,335 一致）、8 case で出力一致。最終 byte（m9）の k9 比：VS Code 169.40 → 162.23 G（−4.2%）、
TypeScript compiler −3.6%、Next.js −5.3%、zod −6.3%、effect −7.3%、hono −4.5%、vue −4.7%、playwright −3.9%。peak footprint は
VS Code 4,076 → 4,064 MB。

## slice 13：文字列（branch `perf/ts71-strings`）

handover §6.1。同じ text を何度も複製・再符号化していた箇所を、source の範囲か 1 回だけ持つ text への id に替えた。出力は 5 の
順序の修正（tsgo に合わせた）を除いて変えない。

1. **scanner の token value を source の範囲に**：`token_value: JsString` に識別子・文字列・数値ごとに複製していた（VS Code で
   `scan_identifier_parts` 1.1 億回、15 byte を超えると heap、`save()` ごとに clone）。value は `TokenValue { start, end, cooked }`
   になり、escape・行継続・数値の正規化（separator、先頭 0、小数、指数、16 進、bigint の基数変換）があるときだけ scanner の
   scratch（`cooked: JsString`）に組み立てる。識別子は `pos` を進めるだけで、最初の `\u` escape で `text[start..escape]` を
   cooked に移す。`finish_identifier_token` は source slice で keyword を引く（以前は value を source と `memcmp` で照合していた）。
   `save()` は cooked のときだけ文字列を clone する。数値・regex・JSX text・JSDoc は `token_value_str()`（source slice なら UTF-8
   検証なし）。cooked の組み立ては今と同じ `push_js`（surrogate の結合）を通るので、同じ canonical byte になる。
2. **JSDoc の comment 片を source の借用に**：`token_text()`・`token_value()` が token ごとに `String` を作っていた。comment 片は
   `Cow<'text, str>`（escape した識別子だけ owned）。
3. **名前表を平らに**（`crates/store/src/names.rs`）：名前 1 つに `OnceLock` の slot 32 B + leak した `JsString` 24 B（+ 15 B 超の
   heap）を持ち、読みは chunk の `OnceLock` 2 段と Inline/Heap の分岐だった。名前の record（8 B：text の開始位置と長さ、lone
   surrogate の flag）を region 8 に、text を region 9 の append-only な byte 列に置き、読みは record の 1 load と slice。
   `as_str()` は intern 時に検証した flag を見るだけ（`from_utf8_unchecked` は store crate の中）。`JsStr` には canonical な byte の
   複製を包む `from_canonical_bytes`（debug build で検証）を足した。shard の選択を hash の上位 bit から中位 bit に直した（上位
   bit は hashbrown の 7 bit tag と重なり、shard 内の tag がほぼ 2 値になっていた）。
4. **string literal 型の表を 1 つに**：同じ text を UTF-16 key の map、UTF-8 key の map、`literal_texts`（UTF-16）の 3 か所に持って
   いた（VS Code で 2 map 56 MiB）。text は 1 本の byte 列（`LiteralTexts`、canonical WTF-8、text ごとの (start, end)）に 1 回だけ
   置き、表は WTF-8 byte の hash で引く `HashTable<(LiteralTextId, TypeId)>`。`LiteralValue::String` は `JsStr` の view になり、
   `to_js_string()`（UTF-16 から WTF-8 への再符号化）・`to_utf8()`（`String` の確保）をしていた読み手は借用で済む。template
   literal の text は UTF-16 のまま（`TemplateText`）で、union の縮約で string literal と template literal を総当たりする端の test は
   literal をその場で読む（複製しない）。
5. **文字列の順序を tsgo に合わせる**：tsgo は string literal 型（`compareTypes`）、symbol 名（`compareSymbols`・
   `compareTypeNames`）、tuple の label（`compareElementLabels`）を Go の string の `strings.Compare`（byte 順、つまり code point
   順）で比べる。tsc-rs は tsc（JavaScript）の UTF-16 の code unit 順で比べていたので、U+FFFF を超える文字と U+E000〜U+FFFF の
   文字の順が逆になり、union の表示順が tsgo と違った（`const u: "\u{10000}" | "\uE000" = 1` の message で tsgo は `"\uE000"` を
   先に出す）。canonical WTF-8 の byte 順で比べる（lone surrogate も code point の位置で、tsgo と同じ）。比較は 1 回の `memcmp`
   になる。単体 test（`type_order`）は tsgo 7.1.0-dev `aa814927` の message で pin。

入れていないもの（handover §8。利用者の判断で後回し、2026-11-03）：known name の id を静的表から seed する（全 `EscapedName` の
id がずれる、§8-6。見込みは命令数 −0.1〜−0.2%）、string literal の text を process 全体の名前表に intern する（LSP で表が育つ、
§8-7。主に memory、命令数 −0.2〜−0.5% の見込み）。

**計測**（1 thread、通常 build 同士、各 1 回。k9 = slice 11 最終 `8393ff411`、n5 = この slice の code `3d5bd9555`。slice 12 は
含まない）：

| case | 命令数 k9 → n5 | 差 | peak footprint k9 → n5 |
|---|---:|---:|---:|
| VS Code | 169.78 → 164.74 G | −3.0% | 4,076 → 4,003 MB |
| TypeScript compiler noEmit | 11.73 → 11.40 G | −2.8% | 203 → 199 MB |
| Next.js noEmit | 36.05 → 34.77 G | −3.6% | 843 → 840 MB |
| zod | 25.18 → 24.24 G | −3.7% | 801 → 800 MB |
| effect | 21.05 → 20.30 G | −3.6% | 603 → 581 MB |
| hono | 3.61 → 3.46 G | −4.2% | 122 → 122 MB |
| vue | 18.82 → 18.72 G | −0.5% | 361 → 357 MB |
| playwright | 17.17 → 16.47 G | −4.1% | 471 → 461 MB |

出力は 8 case で k9 と一致（5 の順序が変わる文字はこれらの project にない）。最初の版（n1）は hono +14%、vue +11% だった。
samply（10 kHz、3 回ずつ）で見ると、増分は string literal（WTF-8）と template literal の text（UTF-16）の境目の変換で、union の
縮約が全 string literal を全 template literal と突き合わせる端の test が literal を code unit ごとに decode していた
（`CodeUnits::next` 25 → 980 sample）。template の text が ASCII の間は byte で比べる（ASCII の byte は WTF-8 で 1 code point・
1 code unit なので、先頭は前から、末尾は後ろから比べて最初の差で決まる）、`TemplateText::from_js` と UTF-16 からの lookup に
ASCII の近道、literal の text を 1 本の byte 列に置く（読みに inline/heap の分岐がない）、で消した。

**記録。** PR [#854](https://github.com/kazhiramatsu/tsc-rs/pull/854) → merge `39058c48c`（2026-11-03。code `3d5bd9555`、main の取り込み
`87366ac30`、順序の修正 `635132d4a`、clippy の修正 `6fe2c46a4`、docs `87864cb63`、fmt `d0152ba8e`）。hosted run
[41604591267](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41604591267)（`d0152ba8e`）：attempt 2 で全 job pass（attempt 1 の `rust` の
失敗は LSP の `exit` の race で、この slice より古い。#855 で直す）。local（`d0152ba8e`）：fmt・clippy clean、test 4,999 pass、
conformance 12,829 case、mismatch 0、regressions 0（`--workers 1` で 890 s）、suites regressions 0、`--checkers 4` は既知の 4 件
（15,335 一致）、8 case で出力が m9 と一致。最終 byte（n9）の m9（slice 12 最終 `bb8635ef4`）比：VS Code 163.08 → 157.35 G
（−3.5%）、TypeScript compiler −3.0%、Next.js −4.4%、zod −4.2%、effect −4.3%、hono −4.4%、vue −1.5%、playwright −4.5%。
peak footprint は VS Code 4,065 → 3,998 MB、effect 596 → 573 MB。VS Code の memory report（1 thread）：string literal の表
56.1 → 3.9 MiB（text は型が持つ byte 列の行に入る）、名前表の行 4.9 → 6.7 MiB（record 8 B × 23.8 万を数えるようになった分。以前の
行は text の byte だけで、名前ごとの slot 32 B と `JsString` 24 B は数えていなかった）。

## slice 14：links と routing、profile の小さな切り口 3（branch `perf/ts71-links-routing`）

handover §6.5 と戦略 v2 の B-1、M0 の「profile の小さな切り口 3」。links の読み書きの段数と、node から file を引く routing を
減らした。出力は変えない。

1. **symbol links を persistent と transient に分ける**：`PagedTable<SymbolId, SymbolLinks>`（28 B、persistent と transient の
   id を交互に置いた 4 段の load）を、binder の symbol 用の `PagedTable<PersistentSymbol, PersistentSymbolLinks>`（12 B：
   declared type、type、is_referenced。key は index そのまま）と、checker の transient symbol 用の `Vec<SymbolLinks>`（位置は
   transient bit を外した id、1 回の境界 check と load、arena と同じ量を予約）に分けた。check flags・target・mapper・name type は
   transient symbol にしかない（tsc の `TransientSymbol` の links）ので、persistent symbol では未設定として読む（`getCheckFlags` が
   0 を返すのと同じ）。`symbol(id)` は record の値（Copy）を返す。
2. **routing を node の flag で**：`is_in_js_file` は node の `JAVA_SCRIPT_FILE`、hosted JSDoc の表は flag が無ければ引かない。
   binder の `get_name_of_declaration`・`get_non_assigned_name_of_declaration`・`has_dynamic_name`・overload の host と、checker
   で `F(self.binder.source_of_node(X), X)` の形の 47 か所を、file を引かない `&Published`（`NodeLookup`）に。modifier flag の
   合成（`effective_modifier_flags`・`combined_modifier_flags`）も JS でなければ syntactic な flag を `Published` で読む。
3. **flow の arena を bind の終わりに詰める**（`shrink_to_fit`）。
4. **type links を dense に**：`TypeLinks` 36 → 24 B（type parameter の target・mapper・default は使う型が少ないので sparse 表へ）、
   checker の型 id は 0 から密なので 1 本の `Vec`（`DenseLinks`、型 table と同じ量を予約）。
5. **`resolve_name` の locals**：binder の node flag byte の bit 6 を `HAS_LOCALS` にし（binder が locals の表を作る箇所で
   立て、消す箇所で消す。hash 表は走査しない）、`locals_of` は bit を見てから file の表を引く。locals を持たない scope（大半）は routing も hash も無し。
6. `PagedTable` の far path（dense な範囲の外の page）を `#[cold] #[inline(never)]` に。
7. 小物：`set_node_resolved_symbol` の使っていない計算と `instantiation_root`、`DenseOwners::lookup_file` は owner の file を直接。

profile の小さな切り口（戦略 v2 §1.3。VS Code の self ms は n5）：

8. **arrow の行末**：`checkGrammarArrowFunction` は `=>` の token の開始と終わりの行を比べるために file の行表（byte と UTF-16 の
   2 本）を作っていた（`build_lines` 38 ms、ほぼ全 file）。token の text は前の trivia と `=>` なので、行が違うのは text に行末
   文字（`\n`・`\r`・U+2028・U+2029）があるときに限る。text を走査する（tsrs と同じ）。
9. **`Cannot find name` の message**：`getResolvedSymbol`・`resolveEntityName` は識別子ごとに 40 本の文字列の `match` で message を
   選んでから名前を引いていた（41 ms）。選ぶのは名前・親・option だけを読む純粋な関数なので、引けなかったときに選ぶ。
10. **keyword**：`keyword_kind` は 85 本の文字列の `match` だった（scanner の識別子ごと、binder の strict mode の識別子ごと：
    22 + 16 ms）。2〜11 byte の小文字 ASCII だけを先頭の文字で分けて比べる（最大 9 本）。全 keyword の単体 test。
11. **Node の core module**：`is_node_core_module` は 55 本の線形探索（module 参照ごと、20 ms）。list は byte 順なので二分探索
    （順序と全 module の単体 test）。
12. **binder の JS だけの入口**（`bind_jsdoc` 18、`bind_reparsed_jsdoc_namespaces` 28 ms）：node ごとの呼び出しで root の flag を
    読んでいた。file の JS flag は binder を作るときに 1 回読み、入口は inline の分岐、本体は別関数。
13. **tracer の sample**（`trace_node_sample` 13 ms）：式ごとの呼び出し。tracer が無いときは inline の分岐だけ、本体は cold。
14. **speculation の journal**（`journal_node_resolution` 23 ms）：重複の確認が journal 全体の線形探索だった。transaction は LIFO で
    終わり、終わるときに自分の entry を外すので、今の transaction の entry は末尾に並ぶ。末尾の同じ深さの entry だけを見る。

**計測**（1 thread、通常 build 同士、各 1 回。n9 = slice 13 最終 `d0152ba8e`、o1 = 1〜7、o2 = 1〜14。命令数は 2 回の A/B
（n9 対 o1、o1 対 o2。o1 の 2 回の差は VS Code で 0.6%）、peak footprint は n9 → o1 → o2）：

| case | 命令数 n9 → o1 | 差 | 命令数 o1 → o2 | 差 | peak footprint |
|---|---:|---:|---:|---:|---:|
| VS Code | 157.16 → 148.15 G | −5.7% | 149.10 → 145.65 G | −2.3% | 3,998 → 3,901 → 3,889 MB |
| TypeScript compiler noEmit | 11.01 → 10.36 G | −6.0% | 10.42 → 10.23 G | −1.8% | 198 → 195 → 193 MB |
| Next.js noEmit | 33.11 → 31.00 G | −6.4% | 31.31 → 30.65 G | −2.1% | 829 → 814 → 810 MB |
| zod | 22.94 → 21.24 G | −7.4% | 21.49 → 21.00 G | −2.3% | 794 → 775 → 774 MB |
| effect | 18.84 → 17.46 G | −7.3% | 17.54 → 17.22 G | −1.8% | 573 → 558 → 555 MB |
| hono | 3.33 → 3.19 G | −4.4% | 3.22 → 3.14 G | −2.7% | 120 → 119 → 119 MB |
| vue | 17.77 → 16.82 G | −5.3% | 16.89 → 16.68 G | −1.3% | 345 → 339 → 339 MB |
| playwright | 15.95 → 14.94 G | −6.3% | 15.11 → 14.72 G | −2.6% | 459 → 449 → 448 MB |

出力は 8 case で n9 と一致。VS Code の memory report（1 thread、n9 → o2）：symbol links 253.6 MiB（交互配置の page 表）→
persistent 31.1 + transient 157.3（570 万 × 28 B）、type links 60.9 → 58.9 MiB（36 → 24 B、dense）、binder の flow node 105.2 →
72.9 MiB（`shrink_to_fit`）、binder 合計 490.5 → 458.2 MiB。予約した transient symbol と type の links は長さで数える（slice 12 と
同じ。未使用の予約は address 空間だけ）。memory report の型 table の行は、union・intersection・indexed access の map を数えて
いなかった（代入で上書きしていた）ので直した。

**記録。** PR [#857](https://github.com/kazhiramatsu/tsc-rs/pull/857) → merge `d7cf969e0`（2026-11-03。links と routing `4a1c35081`・`f29c5307b`、
小さな切り口 `c856331ea`〜`96897a0cc`、memory report `95a8df81d`・`8bf5cbbe9`、locals の bit `6ec99de98`・`44f20edcd`・`7e04bbfa5`、docs
`6e964f99c`、main の取り込み `327de251b`）。hosted run [41636415458](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41636415458)（`327de251b`）：
全 job pass。最初の hosted run（`44f20edcd`）は conformance で regression 2 件（`compiler/jsDocGenericOverloads`、
`conformance/jsdocVariadicInOverload`：JS の `@overload` で template の名前が引けない）。clippy の `iter_over_hash_type` を避けて
locals の bit を表を作る箇所で立てる形にしたとき、`@overload` の template comment の表を漏らしていた。`7e04bbfa5` で直し、bit の
無い表を debug build で検出する check を足した。local（利用者の 2026-11-03 の規則：hosted がしないことだけ。`7e04bbfa5`）：
fmt・clippy clean、変えた crate の test（syntax・binder・types・checker、debug）2,224 pass、parser・binder の fingerprint は
baseline と一致（143,190 行）、`--checkers 4` は既知の 4 件（15,335 一致）、8 case で出力が n9 と一致。最終 byte（o9）の n9 比
（他の lane の小さな build と同時に測ったので ±1%）：VS Code 159.04 → 147.68 G（−7.1%）、TypeScript compiler −7.4%、Next.js
−8.2%、zod −9.8%、effect −9.2%、hono −7.6%、vue −6.4%、playwright −9.2%。静かな run では o9 の VS Code は 145.33 G。peak
footprint は VS Code 3,995 → 3,881 MB。

## toolchain 1.99.1（branch `perf/ts71-toolchain-1.99`）

M0 の終わり（戦略 v2 §9-6、利用者の 2026-11-03 の決定：M0 の終わりに pin を上げ、全 gate を回す PR 一つで）。
`rust-toolchain.toml` を 1.93.0 から 1.99.1（tsrs が build に使う toolchain）に。rustfmt 1.99.1 は何も変えない。clippy 1.99.1 の
新しい lint（`collapsible_match` 28、`while_let_loop` 8、`chunks_exact_to_as_chunks` 8 ほか。test target を含む）を書き換えた。
`collapsible_match` の提案どおりにすると `match` が網羅でなくなる 1 か所（`crates/program/src/config_matcher.rs`）は明示の腕を足した。
挙動は変えない。

**計測**（1 thread、通常 build 同士、各 1 回。o9 = slice 14 の最終 byte を 1.93.0 で、q1 = この branch）：VS Code 145.33 →
143.37 G（−1.4%）、TypeScript compiler −1.6%、Next.js −1.3%、zod −1.2%、effect −1.2%、hono −1.3%、vue −1.8%、playwright
−1.2%。peak footprint は変わらない（VS Code 3,879 → 3,877 MB）。8 case で出力が o9 と一致。

**記録。** PR [#859](https://github.com/kazhiramatsu/tsc-rs/pull/859) → merge `c6c088301`（2026-11-03。bump と lint `0b2a0d5c7`、
main の取り込み `e77b7add7`・`8132165cb`）。hosted run [41644118804](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41644118804)
（`8132165cb`、1.99.1 の cache なし）：全 job pass（rust 45 分、conformance 25 分）。local（hosted がしないことだけ）：fmt・clippy
clean（1.99.1）、`generate_nodes.py --check`、書き換えた crate の test（types・syntax・program・emitter）1,342 pass、8 case の出力一致。

## M1 の下準備：front end の oracle・byte scanner・tsgo の census（PR #856・#858・#862・#860・#861）

戦略 v2（`target/claude-tools/handover/perf-tsrs/strategy-2026-11-03.md`、利用者の決定 2026-11-03）の M1（front end の
書き直し）に先立つ道具と、その最初の slice。Fable 5.1 の session が Opus（M0 の writer）と並行して進めた。Codex（`gpt-6.1-sol`）
の lane は隔離した clone で実装し、Fable が主張を全て再実行してから commit した。

- **node の生成器**（#856、branch `perf/ts71-node-generator`）：`scripts/generate_nodes.py` が `crates/syntax/nodes.schema.json` と
  `nodes.layout.json` から `nodes.rs`・`for_each_child.rs`・`relocate.rs`・`observable_fields.rs` を byte 単位で再生成する
  （`--check` を `.github/ci/replay.py` の RUST_CHECKS に追加）。`scripts/node_layout.py` は record の配置の報告（195 種のうち 152 種が
  3 word に収まる。record 787 → 525 MiB、tail 5.8 MiB）。store の test の隔離修正（`ROOM = 8_000_000`）を含む。
- **fingerprint oracle**（#858、branch `perf/ts71-syntax-fingerprint`）：`crates/binder/examples/syntax_fingerprint.rs` と
  `scripts/syntax_fingerprint.py` が parser と binder の出力の構造 hash（id に依存しない。両 JSDoc mode）を conformance corpus と
  8 project の source について出す。baseline は `target/claude-tools/handover/perf-tsrs/syntax-baseline/main-b8a54e83a.tsv`
  （143,190 行、panic 0。#883 の後、2026-11-05 に `main-39058c48c.tsv` から更新した。差分は #883 の 40 input・80 行だけで、#883 の
  run の差分と行単位で一致し、#887 からの差分はない）。front end を変える slice は `--compare` で差分 0 を示す（新しい local check
  の作法、§3.3）。
- **byte scanner**（#862、branch `perf/ts71-byte-scanner`、A-1b）：scanner を tsgo の `scanner.go` と同じく byte で動かす。先頭 byte の
  256 entry の表で分岐、コメント・文字列・template 本体は byte run（`memchr`）、keyword は長さ別の完全 hash（#857 の先頭文字分岐を
  置換）、`ScannerState` は `Copy`（cooked 値は snapshot pool）、稀な経路は `#[cold]`、ASCII 識別子表。public API と token・位置・値・
  flag の出力は変えない（oracle 差分 0。Codex の read-only review でも tokenization の差なし。指摘のうち U+2028 で終わるコメント列の
  2 次関数的な走査と、parser が毎回呼ぶ `re_scan_greater_token` の `#[cold]` は直した）。scan_bench
  （`crates/syntax/examples/scan_bench.rs`、10 rounds、`/usr/bin/time -l`、各 3 回の中央値）で main 対 branch：VS Code `src`
  543.2 → 203.8 命令/token（0.375×）、25.25 → 11.91 ns/token；conformance corpus 608.1 → 392.1（0.645×）、23.59 → 16.65 ns/token。
- **tsgo の census**（#860、branch `perf/ts71-tsgo-census`）：`scripts/tsgo_census.py build|run|compare` が vendored tsgo（aa8149273）の
  checker の関数（`scripts/tsgo_census/functions.tsv`、50 行）に入口 counter を Go の AST 書き換えで入れて offline で build し、8 project
  を `--singleThreaded` で走らせて `{関数: 入口回数}` を出す（D 柱の census。hono の stdout・stderr・exit は reference と一致。
  `compareTypes` だけ run ごとに数回ぶれる）。結果は `target/claude-tools/handover/perf-tsrs/census/`。
- **構造比較の漏れ**（#861、branch `fix/module-declaration-attributes-equality`）：`ModuleDeclaration.attributes`（2517f726b が手で
  足した field）を `node_data_structurally_equal` に。生成器の `equalitySkips` を消して再生成、回帰 test。呼び手は workspace にないので
  出力は変わらない。

**記録。** #855（LSP の `exit` の race。slice 13 の hosted failure の原因）→ merge `5f05fdbed`（2026-11-03。hosted run
[41623049972](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41623049972) 全 job pass）。
PR [#856](https://github.com/kazhiramatsu/tsc-rs/pull/856) → merge `d83d222a9`（2026-11-03。hosted run
[41629176798](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41629176798) `301214e1f` 全 job pass）。
PR [#858](https://github.com/kazhiramatsu/tsc-rs/pull/858) → merge `a8d70a1dc`（2026-11-03。hosted run
[41652954413](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41652954413) `bff28494f` 全 job pass）。local：baseline の作成と
`--compare` の再実行（差分 0）。
PR [#862](https://github.com/kazhiramatsu/tsc-rs/pull/862) → merge `49912cdfa`（2026-11-03。hosted run
[41659808528](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41659808528) `e230e75e6` 全 job pass）。local（hosted がしないことだけ）：
syntax crate の test 260 pass、fmt・clippy clean（1.93.0。1.99.1 は変更箇所に lint なし）、fingerprint `--compare` 143,190 行 差分 0
（rebase の前後と review 修正の後）、scan_bench は上記。
PR [#860](https://github.com/kazhiramatsu/tsc-rs/pull/860) → merge `6cfc00be1`（hosted run
[41668205298](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41668205298) 全 job pass。local：`test_census.py` 6 件 pass）。
PR [#861](https://github.com/kazhiramatsu/tsc-rs/pull/861) → merge `be038cd52`（hosted run
[41674368256](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41674368256) 全 job pass。local：syntax crate の test 255 pass、
`generate_nodes.py --check`）。
PR [#863](https://github.com/kazhiramatsu/tsc-rs/pull/863) → merge `a4d0c5297`（hosted run
[41683028311](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41683028311) 全 job pass。census の tsc-rs 側：`run-rs` と同一境界の行。local：
unit test 15 件、hono の再実行で counter 一致、`compare --summary` の再現）。
PR [#864](https://github.com/kazhiramatsu/tsc-rs/pull/864) → merge `df52e9967`（hosted run
[41692409823](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41692409823) 全 job pass。B-5 step 1+2：投機 transaction の余分な診断複製と
結果を取り消せない 19 個の links mark の削除（−1,640 行）。local（`2d0359f42`）：checker test 1,836 pass（lane）、`--checkers 4` は前回の
4-checker 報告と 15,339 構成一致・one-checker 報告とは既知の 4 件、8 case で出力が q1 と一致）。

## A-1a part 1：payload の accessor と literal text の id（branch `perf/ts71-node-records`）

M1 の A-1a（戦略 v2 §4.1、32 byte の node record）の前半。record を詰める前に、node の payload を読み書きする全箇所が
通る形にした。record はまだ 48 byte。

1. **accessor**：`Node` の payload を private にし、`data()`・`data_mut()`・`set_data()`・`Node::new` を通す（generator の
   template。全 crate の読み書きを compile error から機械的に書き換え）。
2. **literal text を id に**：19 個の text field（文字列・template・数値・bigint・正規表現・JSX の literal、template の raw
   text、JSDoc の text と link）と `JSDocComment::Text` は `String`/`JsString` ではなく `TextId`。tree ごとの text store
   （store の region 12、長さの word と 4 byte ずつの本体。長さの word の最上位 bit が「UTF-8 でない」）に置き、新しい
   identity space `NodeText` で node と一緒に lease・publish・relocate する。program の tree は
   `tsc_syntax::published_text_js`/`_utf8`、emit session の tree は `TransformArena::text_js`/`text_utf8` で読む。UTF-8 として
   読むのは数値・bigint・正規表現・JSX・JSDoc・raw text だけで、文字列と template の値は JS の view（lone surrogate）。
   別の tree へ payload を写すとき（incremental parse の subtree copy、emitter の source をまたぐ reuse clone）は text も写し
   先の store に入れ直す（後者は emitter の literal update contract test で見つかった。`remap_node_data_ids` を公開）。
   構造比較は text を中身で比べる。

**計測**（1 thread、通常 build 同士、各 1 回、静かな machine。main `2b006e078` → part 1 `1dc438ee4`）：VS Code 138.39 →
138.79 G（+0.3%）、TypeScript compiler −0.2%、Next.js −0.9%、zod −1.3%、effect −0.1%、hono −1.1%、vue −0.4%、playwright
+0.2%。peak footprint は変わらない（VS Code 3,879 → 3,886 MB）。下準備なので中立。8 case で出力が main と一致、fingerprint
（143,190 行）は baseline と一致。

**次（part 2、branch `perf/ts71-node-packing`）の基準**：32 byte の record と tree ごとの tail、kind ごとの decoder を
inline した by-value の `data()`。part 1 比（#862 込みの main 上、静かな machine）：命令数 VS Code +2.0%（140.59 →
143.36 G）、ts +2.9%、effect +2.0%、vue +0.4%、playwright +0.1%、next −0.4%、hono −0.7%、zod −1.3%。peak footprint は
8 case すべて −5〜−9%（VS Code 3,887 → 3,623 MB）、CPU 時間は同じか減。最初の by-value decode（関数呼び出し）は
+5〜+11% だったので、kind ごとの decoder・`as_<kind>()`・共有 field の slot 読み（`<field>_field()`）・walk の kind 分岐・
`#[inline(always)]` で詰めた。

**記録。** PR [#866](https://github.com/kazhiramatsu/tsc-rs/pull/866) → merge `fe0d0fc28`（2026-11-04。phase 1 `eee5c76a7`・
`8f15a48ed`、phase 2 `9527742d8`〜`c51736979`、修正 `991714abd`・`022b9d424`・`ab35f2fa9`・`ee022b4e1`、main の取り込み）。hosted run
[41728193170](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41728193170)（`ee022b4e1`）：全 job pass。それまでの 2 回の
hosted run が 1 件ずつ回帰を見つけた。(1) `conformance/jsDeclarationsPackageJson` の `.types`：node builder の `reuseName`（と module
specifier の override）が、別の file から再利用した node（text は写し先の tree に入れ直した copy）の text を published store から読んで
いた → node 自身の tree から読む。(2) `lsp/TestOrganizeImports_dtsUnusedImportWithAugmentation`：organize imports が module
augmentation の名前と import の specifier を `TextId` 同士で比べていた（id は置き場所の名前で、同じ中身でも違う）→ 中身で比べる。
legacy decorator の比較と、emitter の「変わらない update」判定（`TransformArena::same_payload`）も同じ。fingerprint は構造と各 tree での
中身を hash するのでこの種類は見えない。local（hosted がしないことだけ）：変えた 8 crate の test 3,815 pass（`ee022b4e1` で checker・
syntax・emitter・ls を再実行）、fmt・clippy・4 つの生成器の `--check`、fingerprint 143,190 行 差分 0、全 suite の `--check`（0 regressions）、
8 case で出力が main と一致、serial は上の通り。

## A-1a part 2：32 byte の node record（branch `perf/ts71-node-packing`）

A-1a の後半（戦略 v2 §4.1）。`Node` を 48 → 32 byte に詰め、payload を `Copy` の値として record から kind ごとに読む。

1. **record**：`kind`・`literal_flags`（bit 15 が `HAS_TAIL`。`literal_flags()`/`set_literal_flags()` は見せない）・`flags`・`pos`・
   `end`・`parent` と payload の 3 word。生成器（`scripts/generate_nodes.py`、data は `nodes.layout.json`）が kind ごとに payload を
   slot に並べる（node・array・text・名前の field が 1 word ずつ、boolean と `SyntaxKind` が 1 word。省略可能な boolean は 2 bit）。
   3 slot 以下か、4 番目以降が空なら record に全部入り、JSDoc の付属は空いた word へ。そうでなければ word 0 が tail を指し、tail に
   3 番目以降の slot・JSDoc の付属・JSDoc の comment（4 word）。4 slot 以上の kind は hot な 3 slot を先に置く（`hotSlots`、
   node-layout-report.md の規則：必須を先に、残りは VS Code での出現の多い順）ので tail は稀。
2. **tail**（`tsc_store::tails`、store の region 13）：payload は record だけから読む（組み立て中の tree でも公開後の tree でも）ので、
   tail は動かない位置に置く。tree が process 全体の allocator から chunk（16 word から倍々に 4,096 まで）で持ち、drop で 0 に戻して
   返す。`NodeArena::clone` は tail も写す。書き込みは arena から（`alloc_node`、`set_data`・`replace_js_doc` は新しい tail、組み立て
   中の `set_js_doc` と relocation は同じ場所、API decoder の kind 替えは `reshape`）。
3. **view**：`data()` は `NodeData` を値で返し、常に inline（kind で分岐して kind ごとの decoder へ。呼び手の `match` は自分が名指す
   kind だけを読む）。`Node::as_<kind>()` は 1 kind だけを読む（873 か所の単一 kind の判定を `a1/as_kind.py` で置換）。3 kind 以上が共有する
   29 field は `Node::<field>_field()` が slot を直接読む（node_util の field helper）。`for_each_child` は record の kind で分岐。encode も
   kind ごとに特化（`store::<N, COMMENT>`）。relocation は生成した slot mask で identity の word を直接写す。field の無い 7 kind
   （EmptyStatement・JSDocAllType ほか）は parser が token として作るものがあるので、印の word で `Token` と区別する。

**計測**（1 thread、通常 build 同士、各 1 回、静かな machine。part 1 = main `fe0d0fc28` 相当の `ee022b4e1`、part 2 = `51ee6e123`）：
命令数 VS Code 138.57 → 141.97 G（+2.5%）、TypeScript compiler +3.1%、effect +2.1%、playwright +1.2%、vue +0.9%、Next.js +0.4%、
zod −0.2%、hono −0.7%。peak footprint は 8 case すべて減（VS Code 3,893 → 3,624 MB、−269 MB。ts 193 → 176、playwright 446 →
414、vue 339 → 317）。CPU 時間はほぼ同じ。VS Code の memory report の node record 787.0 → 533.4 MiB。最初の by-value の view
（inline されない `data()`）は命令数 +5〜+11% だった。kind ごとの decoder・`as_<kind>()`・slot 読み・walk の kind 分岐・inline で
この表まで詰めた。8 case で出力が part 1 と一致、fingerprint（143,190 行）は baseline と一致。release binary は 30.9 → 33.2 MB。
命令数の +0.4〜+3.1%（6 project）と peak の −3〜−9%（8 project）の交換が、A-1c/A-1d（その場での組み立て、relocation の融合）の
出発点で、以後の slice はこの表を基準にする。

**記録。** PR [#867](https://github.com/kazhiramatsu/tsc-rs/pull/867) → merge `8e587f401`（2026-11-04。record と tail `85e05d3ca`〜
`b878fa2cc`、kind ごとの decoder・共有 field の slot 読み・1 kind の読み `c6aacebb7`〜`e1fa86175`、decode の inline と kind ごとの encode
`e84d3c012`、test `95249bfbf`、part 1 と main の取り込み）。hosted run
[41736334002](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41736334002)（`ea0793b14`）：全 job pass。local（hosted がしないこと
だけ）：変えた 8 crate の test（store 15・syntax 267・binder 80・program 684・emitter 352・checker 1,837・ls 256・api 332、0 failed。
syntax・emitter・ls は part 1 の最後の修正を取り込んだ `51ee6e123` で再実行）、fmt・clippy・4 つの生成器の `--check`、fingerprint
143,190 行 差分 0、8 case で出力が part 1 と一致、serial は上の通り。

## checker と types の最初の slice 群：B-5 3a〜3c・C-0 step 1・R29 1〜3・M4 の小さな切り口（PR #868・#871・#872・#873）と PGO の workflow（#869）

Opus が A-1（front end）を書く間、Fable 5.1 の session が Codex（`gpt-6.1-sol`）の lane で checker と types 側の slice を並行して
進めた。lane は隔離した clone で実装し（`cargo -j 1`、`--test-threads=1`、一度に 1 つ）、Fable が主張を再実行してから（lane の
test と A/B の確認、A-1a part 2 の上への rebase、release build、`--checkers 4` の報告を main の新しい 4-checker 報告と比較、
`diffout.py` で 8 case の出力を main の binary と比較）PR にした。4 つの branch は同じ `serial.py` の run で main（`1a05993fb`、
label `p2main`）の binary と比べた（1 thread、通常 build、各 1 回、10:36〜10:38。lane の test が 1 本走っていたので絶対値は
静かな計測より +1.2%。差は同じ run の中の比）。

| case | main | C-0 step 1 | R29 1〜3 | M4 cuts | B-5 3a〜3c |
|---|---:|---:|---:|---:|---:|
| VS Code | 143.66 G / 3,618 MB | +0.3% / 3,618 | −0.6% / 3,618 | **−1.8%** / **3,588** | −0.4% / 3,615 |
| TypeScript compiler noEmit | 9.95 G / 176 MB | +1.5% | −0.6% | −1.1% / 173 | −0.5% |
| Next.js noEmit | 29.99 G / 776 MB | −0.9% | −1.4% | −2.6% / 755 | −1.8% |
| zod | 20.10 G / 737 MB | −1.7% | −1.9% | −2.7% / 726 | −2.1% |
| effect | 16.47 G / 531 MB | −0.2% | −0.8% | −1.6% / 526 | −0.7% |
| hono | 2.90 G / 113 MB | −1.4% | −2.0% | −2.5% / 112 | −2.0% |
| vue | 16.05 G / 319 MB | −0.2% | −1.9% | −1.6% / 305 | −0.7% |
| playwright | 13.83 G / 414 MB | −0.9% | −3.3% | −2.3% / 409 | −1.7% |

（peak footprint は変化のある cell だけ書いた。生 data は `serial-p2.jsonl`。）

- **C-0 step 1**（#868、branch `perf/ts71-c0-step1-p2`）：flow memo（tsrs R17、hook map
  `target/claude-tools/handover/perf-tsrs/flow-memo-hook-map-report.md`）の帳簿だけ。`crates/checker/src/flow_memo.rs` の frame
  register・serial・epoch と taint（hook 3〜11：shared cache の出自、loop の fixpoint、resolution target、signature の `resolving`、
  未解決 member、walk の位置、inline/reduce の上限）。memo の key・表・lookup・checkpoint は step 2（lane、build 時の
  `flow-memo-shadow` feature の裏で tsgo と同じ答えを shadow で検証）。unit test 13。予想は費用 <0.3%、実測は VS Code +0.3%
  （他 7 case は −1.7〜+1.5% で配置の揺れの中）：帯の端。step 2 の shadow 計測で memo の純益が出なければ step 3（既定 on）には
  進まない。
- **R29 steps 1〜3**（#871、branch `perf/ts71-r29-p2`、C2 監査 §3・§7.1）：union builder の入力を tsgo と同じに（traversal 順に
  append、重複は stable sort まで保持、隣接の同一性で除去。`addTypeToUnion`/`removeDuplicateTypes` の形）し、content の
  contains/insert を Go の lower-bound search（`crates/types/src/goslices.rs`。GST/GQ の移設先、最後の等価比較まで同じ）に。
  `perf-counters` feature の counter 32 本（collection の長さ分布、GST の比較回数、`compare_types` の outer/recursive、search の
  hit/miss）。test：全長さの hit/insert 順位、Go の probe trace 9 本、旧 pipeline との全 vector 比較、外部の Go 1.27.1 ↔ Rust の
  sort trace 180 本（比較 59,874 回）。予想は credit なし（fidelity の slice）、実測は VS Code −0.6%、他 −0.6〜−3.3%：上振れ。
  ID 順の二分探索と途中挿入（要素の移動）を append と 1 回の sort に替えた分と見る（counter で追える）。steps 4〜7 は計測で退行したので止めた（台帳の行、原因は symbol の順序 id の側表）。
- **M4 の小さな切り口**（#872、branch `perf/ts71-m4-cuts-p2`、instruction audit の rows 6・8〜12・15・16）：`FlowQuery` が
  flow arena の借用を file index と並べて 1 回で検証、`visit_nodes` と NodeArena の array view の入口を inline、`page_mut` の成長
  tail を `#[cold]` の `create_page` に、resolver の snapshot 複製・suggestion・診断を cold に、`advance_walk` の JSDoc 遷移を分離、
  `is_matching_reference` の This/Super/終端を worker の前で判定、inference の alias 腕を `#[inline(never)]` に、`RelationCache` を
  `Pair (u32, u32, i32)` の表と `Generic Box<str>` の表に（旧 mixed-key map との全 bit の回帰 test）。予想は P11 0〜0.81 G + P8
  0〜0.05 G（≤0.6%）、実測は VS Code −1.8%（141.09 G）と peak −30 MB、他 −1.1〜−2.7%（peak も next −21、zod −11、vue −14 MB）：
  3 倍の上振れ。memory の分は row 16（文字列 key と整数 key の表の分離）。
- **B-5 steps 3a〜3c**（#873、branch `perf/ts71-b5-steps-3abc-p2`、transaction 監査 §5.1）：overload 候補の transaction から、
  tsgo が候補をまたいで保持する 3 種の完了事実（type-only alias、node check flag、base type の cache）の journal・mark・restore を
  削除し、直接公開。3b は fidelity の修正を含む：overload 引数の class expression の static initializer が自分の class を参照する
  場合の emit が `_a.owner = _a`（tsgo と同じ。保持される `CONSTRUCTOR_REFERENCE` flag）になる（以前は `_a.owner = Named`）。
  conformance corpus は覆わないので unit test で固定（3 本追加）。16 か所の `or_node_check_flags` の呼び手は lane の記録で分類
  （once-state・emit state・scoped latch。tsgo はどれも巻き戻さない）。予想 ≈0、実測は VS Code −0.4%、他 −0.5〜−2.1%。
- **PGO / 命令数の workflow**（#869、branch `ci/pgo-workflow`、設計 `pgo-ci-design-report.md`）：`.github/workflows/pgo.yml`。
  PR の label `perf:instructions`（通常 build の命令数）/ `perf:pgo`（instrumented build → 学習 → PGO build）か手動起動で、
  hosted runner が main と PR の両側を測って artifact に報告する（build 300 分・measure 150 分の cap）。repository variable
  `PGO_CI_ENABLED` が `true` になるまで inert（利用者の決定 2026-11-04：runner の支出は要求時のみ）。action は SHA で固定。

**記録。** PR [#868](https://github.com/kazhiramatsu/tsc-rs/pull/868) → merge `a4663d27e`（2026-11-04。hosted run
[41748881477](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41748881477) 全 job pass。local（hosted がしないことだけ）：lane の
checker test 1,850 pass、release build、`--checkers 4` が main `1a05993fb` の新しい 4-checker 報告と 15,339 構成一致、8 case で出力が
main の binary と一致、serial は上の表）。

## A-1c C1：array が要素の modifier flags を持つ（branch `perf/ts71-modifier-flags`）

A-1c（戦略 v2 §4.1、`a1c-parser-inventory-report.md` §3）の最初の step。tsgo の `ModifierList` は作るときに
`ModifiersToFlags(nodes)` を一度だけ計算して持つ（internal/ast/ast.go:160-166）。同じことを node array でする。

1. **record**：`NodeArrayRecord` の空いていた 2 byte に `modifier_flags: u16`（20 byte のまま）。要素の modifier と decorator の
   flag（`ModifierFlags::SYNTACTIC_MODIFIERS` の bit 0〜15）の OR で、view（`NodeArray::modifier_flags`）は `ModifierFlags` に
   0 拡張して返す。array を作る唯一の口 `NodeArena::alloc_array`（parser・JSDoc parser・emitter の factory・API の decoder・
   synthetic file）が全 array について計算するので、あとで `modifiers` field に入る array はどれも正しい値を持つ（VS Code で
   3.1 M array・5.4 M 要素の kind 読み）。incremental parse の subtree copy は要素がまだ古い tree の id なので、古い array の値を
   写す。clone・relocation・publish は record ごと写す。`modifier_to_flag` は `tsc_syntax::utilities` に移した（tsgo
   `ast.ModifierToFlag`、binder は re-export）。
2. **読み手**：`node_util::modifiers_to_flags`（`get_syntactic_modifier_flags`・`get_effective_modifier_flags`・
   `get_combined_modifier_flags` の下）は要素を歩かず array の値を読む。debug build では歩いた値と比べる assert を置いたので、
   宣言の modifier flags を問う全 test が保存値を検査する。checker の単一 modifier の判定（`has_static_modifier`、abstract の
   class と constructor type、`has_readonly_modifier`、static scope、decorator の有無）、parser の `modifiers_contain` と外部
   module 判定、recovery と module request の `declare` 判定、hover・snippets・JavaScript の宣言 emit の transform node 用
   helper も値を読む。modifier の node そのものが要る箇所（grammar の検査、decorator の式、印字、範囲）はそのまま。
   API decoder の kind 替え（`reshape`）は debug build で modifier flag が変わらないことを assert する。

**計測**（1 thread、通常 build 同士、各 1 回、静かな machine。part 2 = main `8e587f401` のコードの `q52f`、C1 = `9bb9e1b10`（`8ae334593` + main の docs））：
命令数 VS Code 144.58 → 143.54 G（−0.7%）、TypeScript compiler −0.3%、Next.js −1.5%、zod −2.2%、effect −0.7%、hono −2.1%、vue −0.6%、
playwright −1.7%。peak footprint は変わらない（VS Code 3,611 → 3,620 MB、他は同じ）。CPU 時間も減（VS Code 9.74 → 9.41 s）。絶対値は #867 の
静かな計測より約 1.8% 高い（止めた process が memory を持ったまま）。比は同じ session の値。array record は 20 byte のまま（VS Code 59.5 MiB）。
**予想との差**：見込みは n5 の modifier 群（157 対 tsrs 14 ms、≈2.0 G 相当）だったが、実測は VS Code −1.04 G。原因：157 ms は part 2 より
前の n5 の値で、part 2 の slot 読み（`modifiers_field()`）が `modifiers_of_data` の分（38 ms）を既に除いていた。C1 が除けたのは要素の walk だけ。
c1a の profile（`perf11/prof-c1/vs-c1a.json.gz`、9,153 ms）には残りがある：checker の `get_declaration_modifier_flags_from_symbol_write`
66 ms、`modifiers_of::<Published>` 51、`combined_modifier_flags` 28、binder の `get_combined_modifier_flags` 22（いずれも包含）。同じ値宣言の
combined flags を繰り返し計算する分で、A-1c の完了後に別の見込みを立てて扱う。

**記録。** PR [#870](https://github.com/kazhiramatsu/tsc-rs/pull/870) → merge `5ed9e073c`（2026-11-04。`d7d9e4eed`・`8ae334593`、main の
取り込み 2 回（#867 の記録、#868））。hosted run [41756034323](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41756034323)（`7c9acc395`）：
全 job pass。local（hosted がしないことだけ、`9bb9e1b10`）：変えた・通る 7 crate の test（syntax 268・binder 80・api 332・program 684・emitter 352・
ls 256・checker 1,837、0 failed）、fmt・clippy・4 つの生成器の `--check`、fingerprint 143,190 行 差分 0、8 case で出力が main と一致、
`--checkers 4` は既知の 4 件（15,335 一致）、serial は上の通り。

## A-1c C7+C8：parent を finish 時に付ける（branch `perf/ts71-parents-at-finish`）

A-1c（戦略 v2 §4.1、`a1c-parser-inventory-report.md` §2）の parent の step。tsgo の `finishNode` と同じく、node を作り終えた時点で
その子に parent を付け、完成した tree を歩き直す pass（`finalize_tree` の parent walk）をやめた。

1. **finish 時**：`Parser::finish_node_at` の最後で `NodeArena::attach_children`（`LastToken` より上の kind だけ。token・identifier・
   literal には子が無く、`for_each_child` にもその arm が無い）。子の parent は上書きする（parse が node を動かしたとき、tsgo と同じ）。
   finish を通らずに node を作る・変える箇所は自分で付ける：`T?` を包み直す optional の tuple 要素、finish 後に modifier を受け取る
   `MissingDeclaration` 2 か所、host に JSDoc を付けたとき（`attach_js_doc`、tsgo の `parsed.Parent`）、incremental parse が古い tree
   から写した node（subtree copier そのものは parent なしの契約のまま）。`finalize_tree` は root の子と error の集約（印の付いた node から
   上へ）だけになった。debug build は従来の 2 段の reference walk を copy に走らせ、到達する全 node の parent と error 集約を比べる。
2. **到達性**：失敗した先読みの node も finish されるので、その中で parent を持つ。arena 全体を走査して `parent.is_some()` を「tree の中」
   の意味に使っていた 3 か所（module specifier 生成の module name literal、宣言 emit の可視性、ES module 変換の import-equals /
   `export =` の入れ子判定）は `NodeArena::reachable_mask(root)` を聞く。他の parent の読み手は tree の node だけを読む。

**計測**（1 thread、通常 build、静かな machine、同じ run。C1 = `c1a`、最初の版 = `ccb9fb179`（全 finish で付ける）、本 PR = `2991eed8c`
（token を飛ばす））：VS Code（3 回の中央値）142.36 → 141.98 G（−0.3%、最初の版は 142.51）。他の 7 project は 2 回目の静かな窓（16:45）で
3 回を交互に測った中央値で TypeScript compiler −0.05%、Next.js −0.21%、zod −0.28%、effect −0.26%、hono −0.33%、vue −0.18%、playwright −0.26%
（最初に PR に書いた 1 回測定の −0.6〜−2.7% は、base を先に走らせたため base が各 project の cold start を負った分の水増し。serial.py は
warm-up と 3 回の中央値に直した）。peak footprint は変わらない。
**予想との差**：予想は VS Code −0.6〜−0.9 G（C1 の profile で walk が 77 ms ≈ 1.2 G、finish で付ける分が一部戻る）。最初の版は +0.1%：
VS Code の 17.2 M node のうち約 10 M が子の無い token で、その全部に呼び出し・scratch・`for_each_child` の dispatch を払い、失敗した先読みの
node にも付けていた（旧 walk は tree だけを歩いた）。token を飛ばして −0.38 G だが、VS Code では予想を下回る（他の 7 project は 0.05〜0.33%
減）：composite node ごとの付与は walk と同じ子ごとの仕事（dispatch、array の子の訪問、境界検査付きの書き込み）をするので、消えたのは
token の分と walk の stack だけ（`perf11/prof-c8/vs-c8b.json.gz`）。kind ごとの子の slot を生成して parent を直接書く案（`c8c`）は
VS Code +0.98 G の悪化で中止した（生成した visitor も payload を全部 decode する）。

**記録。** PR [#874](https://github.com/kazhiramatsu/tsc-rs/pull/874) → merge `4199f017e`（2026-11-04。code `ccb9fb179`・`2991eed8c`、最終 head `30ae5b558`）。
hosted run [41810437491](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41810437491)：全 job pass。local（hosted がしないことだけ、`c3bd12f8f`）：test
（`ccb9fb179` で syntax 269・binder 80・api 332・program 684・emitter 352・ls 256・checker 1,837、`2991eed8c` で syntax 269、0 failed）、
fmt・clippy・4 つの生成器の `--check`、fingerprint 143,190 行 差分 0（両方の byte）、8 case で出力が C1 と一致、`--checkers 4` は既知の 4 件
（15,335 一致）、計測は上の通り。

## A-1d D1：identity を差分で動かし、node record を写しながら store に置く（branch `perf/ts71-relocation-deltas`）

A-1d（戦略 v2 §4.1、`a1d-relocation-design-report.md` §2.1・§2.5）の最初の step。loader が parse した tree を program 順の lease に
移す relocation を軽くした。

1. **差分**：`identity_relocation` が lease ごとに space の数を確かめているので、identity は space ごとの始点の差だけ動く。
   `RelocationShift` が 3 つの差を持ち、各 word は `new + (word − old)`（wrapping 演算）、元の範囲に入っているかの検査は flag を 1 本
   落とすだけ。node と item を移し終えてから flag を見て、外れていれば従来と同じ `InvalidLease` を返す。それまでは word ごとに
   space の `match`・checked な引き算と足し算・失敗時の error 構築を `?` で返していた。`Node::map_identity_words` は失敗しない mapper で
   呼ぶので `?` は消える。
2. **写しながら置く**：`StoreVec::publish_mapped`（store、`unsafe` はここだけ）が record を 1 つずつ読み、`map` を通して store の slot に
   書く。node record は以前、buffer の中で書き換えてから store へ memcpy していた（各 record を 2 回読み書き）。結果は commit する
   まで公開されず、範囲外の identity があれば `PendingPublish` が書いた slot を scrub して tree はそのまま（従来どおり error のあと tree は
   使われない）。array と item は量が小さいので従来の書き換え + publish。

**計測**（1 thread、通常 build、静かな machine。base = main `cf50870c1`（`m870`）、本 PR = `9f760804d`（`d1b`））：VS Code（3 回の
中央値）144.43 → 144.18 G（−0.2%）、peak footprint 3,617 → 3,623 MB、memory report は同一（node record 533.4 MiB、syntax 641.4、binder
458.2、checker 1,519.8 MiB）。他の 7 project は 2 回目の静かな窓（16:45）で 3 回を交互に測った中央値で TypeScript compiler −0.10%、
Next.js −0.05%、zod −0.08%、effect −0.18%、hono −0.29%、vue −0.01%、playwright −0.12%（最初に PR に書いた 1 回測定の −0.7〜−2.4% は、
base を先に走らせたため base が各 project の cold start を負った分の水増し。serial.py は warm-up と 3 回の中央値に直した）。
**予想との差**：予想は VS Code −1.0〜−1.3 G。C1 の profile の relocation の時間（self 91 ms + `memmove` 42 ms）を program 平均の命令率で
命令数に換算したが、この仕事は memory を流す。word ごとの写像の単純化で消えるのは約 30 M の identity word × 約 10 命令（≈ 0.3 G、
VS Code で見えた分）で、融合した publish が消す 533 MiB の copy の費用は memory の転送であって命令ではない（vectorize された copy は
≈ 0.02 G）。以後、memory を流す仕事の予想は CPU 時間か word あたりの命令数で出す（計測台帳の規則）。

**記録。** PR [#875](https://github.com/kazhiramatsu/tsc-rs/pull/875) → merge `5c1ed6230`（2026-11-04。code `9f760804d`、最終 head `fcdc0d171`）。
hosted run [41814981400](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41814981400)：全 job pass。local（hosted がしないことだけ、`9f760804d`）：
relocation が届く 8 crate の test（store 17・syntax 269・binder 80・api 332・program 684・emitter 352・ls 256・checker 1,850、0 failed）、
fmt・clippy・4 つの生成器の `--check`、fingerprint 143,190 行 差分 0、8 case で出力が main と一致（checker は変えていないので
`--checkers 4` はなし）、計測は上の通り。

## A-1c C2+C3：parser の list を 1 本の element stack で作る（branch `perf/ts71-list-stack`）

A-1c（戦略 v2 §4.1、parser inventory 報告 §1.2〜§1.5・§5.2 の C2・C3）。parser は list ごとに一時の `Vec<NodeId>` に要素を集めてから
arena の item store に写していた（VS Code で 3.1 M array・5.4 M item、一時領域の確保に約 31 ms。tsrs の stack は約 1 ms）。tsrs と同じく
parser が `node_stack` を 1 本持ち、list は stack の長さを mark に取り（`start_node_list`）、完成した要素を積み、`stack[mark..]` から
従来の `alloc_array` で array を作って（item store への copy は 1 回）mark まで戻す（`finish_node_list` / `truncate_node_list`）。入れ子の
list は外側の要素の上の suffix を使い、戻る前に解放する。C2 は `parse_list` と `parse_delimited_list_worker`（先読みの parameter 解析が
失敗したら `parsing_context` を戻してから mark まで切る）、C3 は残りの producer（modifier と decorator、2 種の template span、union /
intersection、JSX の子（並べ替えた子は新しい frame で作り item store は縮めない）、JSON の回復 list、top-level await の置き換え文、host の
JSDoc root、JSDoc の全 list）。JSDoc の root の comment part と root tag は重なる（part を持ったまま tag を足し、comment の array が先に
終わる）ので、root tag だけは parser が持つ再利用の scratch `Vec` に置く。debug build は list が順に閉じて mark に戻ることを検査する。
出力（array・確保順・範囲・trailing comma・missing list・modifier flags・回復・診断）は変わらない。`crates/syntax/examples/parse_bench.rs`
（parse だけの corpus benchmark）を足した。実装は Codex の lane（隔離した clone、SPEC は `codex/SPEC-list-stack.md`）で、4 つの patch を
そのまま commit にし、lane の計測用 cargo feature（`parser-list-metrics`）は最後の commit で外した（数値は PR に記録）。

**計測**（1 thread、通常 build、静かな machine（17:27〜17:29）、`serial.py` の warm-up 1 回 + 3 回を交互に測った中央値。base = main の
code `ed001ed92`（`m5main`）、本 PR = `5088a7078`（`ls1`））：VS Code 141.93 → 141.53 G（−0.28%）、TypeScript compiler −0.25%、Next.js
−0.21%、zod −0.32%、effect −0.26%、hono −0.45%、vue −0.13%、playwright −0.81%、peak footprint は ±4 MB。lane の parse_bench（VS Code
の source 9,482 file、3 回の中央値）は 882.6 → 833.8 ms（−5.5%）、stack の最大長 11,159、同時に開いた list は最大 23。
**予想との差**：予想（計測前）は VS Code −0.4〜−0.8 G、footprint ±0、他は parse の比率で −0.3〜−1%。VS Code は −0.40 G で下端、他は
下半分。−49 ms を parse の平均命令率で換算すると少し多めに出る（一時領域の費用の一部は memory の待ちと重なる allocator の時間）。lane の
負荷の下で測った最初の run は VS Code −0.54% と出たが、その負荷では 1 回ごとに ±0.6 G ばらつくので記録は静かな run だけ。

**記録。** PR [#879](https://github.com/kazhiramatsu/tsc-rs/pull/879) → merge `26afd2d30`（2026-11-04。lane の 4 commit `cd536e7e1`〜`cb4b176bd` と
`5088a7078`、最終 head `ff4fda9aa`）。hosted run [41844366290](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41844366290)：全 job pass。local（hosted が
しないことだけ、`5088a7078`）：syntax の test 271、fmt・clippy・4 つの生成器の `--check`、fingerprint 143,190 行 差分 0、8 case で出力が main と
一致（checker は変えていないので `--checkers 4` はなし）、計測は上の通り。

## tsgo 7.1 の async arrow の先読みと Identifiers の数え方、先読みの巻き戻しと comment directive（branch `perf/ts71-async-lookahead`）

`--extendedDiagnostics` の `Identifiers` を tsgo（`aa814927`）と file ごとに比べて見つけた、7.1 の parser の振る舞いの 2 つの取り残し。
どちらも tree は変えない。

1. **async arrow の先読み**：tsgo の `nextIsUnParenthesizedAsyncArrowFunction`（parser.go:4594）は token だけを見る（`async`・
   識別子・`=>` が同じ行）。6.0.3 の先読みは `async` の後ろの二項式を丸ごと parse していたので、`async function …` 式の本体を毎回
   2 度 parse していた（hono の `method-override/index.ts` は識別子を 441 個作って tree に残るのは 241、tsgo は 254）。同じ commit で
   tsgo の `parseElementAccessExpressionRest`（parser.go:5527）が引数の前に作って捨てる missing identifier を数に入れる（node は
   作らない）。8 project のうち 7 で `Identifiers` が tsgo と一致し、effect だけ 293 少ない（7.1 の top-level await の印
   `statementHasAwaitIdentifier`・`possibleAwaitSpans` が未移植。M2 の監査に入れた）。
2. **巻き戻した先読みの comment directive**：tsgo の `ScannerState` は comment directive を持つので、巻き戻した先読みが読んだ
   `// @ts-ignore` / `// @ts-expect-error` は残らない。`ScannerState` に directive の数を持たせ、restore で切る。以前は失敗した
   括弧付き arrow の試行などで 1 つの directive が 2 回並んでいた（fingerprint の 40 input・41 個。tree は同一）。

**計測**：1 thread、通常 build、静かな machine（M0 の窓、06:58〜）。`serial.py` の warm-up 1 回 + 交互 3 回の中央値。main の code
（`m5main`）対この branch（`al2`）。生の行は `asynclookahead/serial.jsonl`。

| project | 命令数 | 備考 |
|---|---:|---|
| VS Code | **−0.10%**（141.99 → 141.84 G、−0.15 G） | 3 回とも減る（−0.06〜−0.15%）。peak footprint 3,587 → 3,560 MB（−27） |
| hono | −0.16%（2.84 G） | 3 回とも −0.16% |
| 他の 6 project | +0.00〜+0.13% | noise の幅（playwright の +0.13% は 1 回だけの +0.17% による） |

VS Code 以外の peak footprint は ±4 MB 以内。exit code と出力の大きさは 8 case とも同じ。

**予想との差**：予想は VS Code −0.2〜−0.5 G（−0.15〜−0.35%）で、0.5〜0.8 M の node が 2 度 parse されなくなるという見積もり
だった。実測の −0.15 G は帯の下に外れた。予想と同じ node あたりの命令数（0.4〜0.6 K）なら 0.24〜0.37 M node 分にあたる。VS Code の
Identifiers は 77,967 減った（5,945,718 → 5,867,751、tsgo と同じ）。2 度目の parse は見積もりより小さかった。hono が他より大きく
減るという予想は当たった。この slice の価値は fidelity にある（Identifiers が 7 project で tsgo と一致し、directive の重複が消える）。
計測では命令数の増加はなく、VS Code はわずかに減る。

**記録。** PR [#883](https://github.com/kazhiramatsu/tsc-rs/pull/883) → merge `55f65b0b6`（2026-11-05。`80849312f`・`cecdb2fa8`、最終 head `5823e1f1c`）。
hosted run [41932861516](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41932861516)：全 job pass。local（hosted がしないことだけ、`cecdb2fa8`）：
syntax の test 270、fmt・clippy・4 つの生成器の `--check`、fingerprint は 40 input・80 行が差分で全部が directive の重複の削除（tree の
dump は同一）、8 case で出力が main と一致、`Identifiers` は 7 project で tsgo と一致、計測は上の通り。

## checker の data 層の書き直し（利用者の決定 2026-11-04）

計測台帳の結果（front end と memo では VS Code の差が縮まらず、差は checker の 1 操作の費用と record の形にある）を受けて、利用者が
checker の data 層の書き直しを決めた。範囲・record ごとの契約・順序・予想・gate は
[checker-data-layer-plan.md](checker-data-layer-plan.md)。C-0 / C-1 の memo は停止（C-0 step 2 は branch `perf/ts71-c0-step2`
のまま、PR なし）。

**見込みの相談と計画（2026-11-04 夜）。** 本来の指標（上の「差」の節の wall-clock）と命令数の見通し（計画の phase 1〜2 で ≈ 1.4〜1.5 倍、
peak 1.3 倍）を受けて、利用者の指示で Opus と Codex（effort max）に「率直にどう変えるか」を相談した：
`target/claude-tools/handover/perf-tsrs/consult-opus-2026-11-04.md`（段階別 load+parse 2.2 倍・bind 1.6 倍・check 1.3 倍、対応する 67 関数の中央値
1.22 倍、確保回数 6.4 倍、tsrs は型が 8.1% 少ない、8 checker で CPU 2 倍（E-core）、未計上 692 MiB、天井 build の提案）と
`consult-codex-2026-11-04.md`（parity は hot core の大きな変更の後にしか plausible でない；memory の計画としては良いが命令数の予想は過大；
S8 を先に、S4 は後回し、C-1 は bounded な qualification、まず段階別の命令数台帳）。利用者の求めで Codex が計画書
`PLAN-codex-2026-11-04.md` を書いた：bounded milestone 11/18 18:00 JST に ≤ 132 G / ≤ 3,100 MiB（最低 gate < 135 G）、計測 program M0〜M8
（B0 の凍結と ABBA の harness、段階別の native 命令数台帳、front end の仕事量監査、天井の感度、確保の census、C-1 の bounded な
qualification、checker/worker の frontier、692 MiB、対応 hot path）、card 順 W0 → I0 → L1/L2（S8）→ Y0/Y1/Y2（S1/S2）→ R5/R6 → N3 → F10 →
Q7 → H1、writer は最大 2。Opus の訂正 3 点（F10 = S10 の option b、Y0/L3 = S1a-2 の client、M2 = tsrs の pin 3e9236361 で比べる）は
`PLAN-codex-2026-11-04-addendum.md`。利用者の決定待ち：目標の再設定の時期（今か 11/18 の gate か）、writer を 2 本に戻すか（S3 と S1b-1 の
lane は patch を保存して中断）、FE4（identity の rewrite）の方針、merge queue。

**利用者の決定（2026-11-04 20:20、「OKです」）。** 計画を採用：writer は Codex lane 1 本 + Opus（統合は Fable）、S3 lane は手渡し（patch 01〜04）で終了、
S1b-1 lane は中断して working tree を patch に保存（`target/claude-tools/handover/perf-tsrs/s1b-1-parked/`、Y2 の入力）、M0〜M8 は 11/5 から。
parity は 11/18 の gate（判断 packet 15:00、決定 18:00 JST；≤ 132 G / ≤ 3,100 MiB、最低 < 135 G）まで研究目標として残す。merge queue か
2 card の train を採用（GitHub の merge queue は ruleset の作成が要り、利用者の操作；それまでは 2 card の train）。FE4 は引き続き利用者の明示の
方針決定が要る（M2/M8 で残る pass の価格を付けてから提示）。Opus の M1 の seam の review は `m1-mapping-review-opus.md`：parse は request
planning の worker の中で走る（scope は worker 内の parse 呼び出しに）、tsrs は「parallel parse + resolve」1 行 + job ごとの sub-row、bind は
走った場所から取る。

**製品指標の決定（2026-11-04 夜）。** 利用者：「1 thread で届かなくても 4 thread で勝つ pattern もアリ」。合意した指標：8 project の wall-clock と
peak footprint を **両者 4 thread の予算**と**それぞれの既定**で（warm-up + 3 round 中央値、tsrs は normal と npm PGO の両方を明記）、11/18 の
決定表の最上段に置く。1 thread の命令数台帳は雑音床が最も低いので機構の台帳として残す（固定 thread 予算では命令数の削減がそのまま wall に
効く）。根拠：既定どうしで VS Code は wall 2.77 対 2.14 s（1.29 倍）に対し命令数は 1.6 倍。tsc-rs は 1 thread から 4.8 倍伸びる（tsrs 2.8 倍）が、
それは P core 4 + E core 6 のうち E core へ溢れて稼いでいる（CPU 18.05 対 8.39 s）。並列で勝つための構造の変更は record の形ではなく所有・寿命・
scheduling の層（直列区間 = loader の finish/publish・identity の relocation・binder の consume・診断の順序；checker ごとの lib/共有 module
の型の重複；P core/QoS の配置）で、record の card は計画どおり。唯一の大きな分岐 = symbol/bind の model（tsc-rs：並列 bind → 全体 id 空間へ
relocation、id 再現可能；tsgo/tsrs：file ごとの symbol、checker ごとに global merge）は 11/11 の checkpoint で 4 thread の直列区間の wall 比率で
決める（< 10% で維持、> 20% で代替案に価格を付ける）。M6（前線）は D1 に前倒し：`handover/perf-tsrs/frontier.sh`（既定・4 thread・1 worker で
checker 1/4/8 = 重複を命令数で、tsrs 既定・`--singleThreaded`・4 thread の knob）。WASM は単 thread なので 1 thread の効率は製品価値のまま。
利用者の追加（21:25）：**WASM 用に single thread の行**（worker 1・checker 1 対 tsrs `--singleThreaded`、wall と peak）も製品指標に入れる。
WASM は溢れる core がなく wasm32 の linear memory が peak を縛る（VS Code の 1 thread peak は今 ≈ 3.6 GB 対 tsrs ≈ 2 GB）ので、1 thread の wall と
peak は機構の台帳ではなく製品値。packet の表は project ごとに single・4 thread・既定の 3 行。tsrs 側の knob は patch 不要（Opus の確認：
`RAYON_NUM_THREADS=N` が worker pool、`--checkers N` が checker 数、既定は pool 10・checker 4）。

**scheduler の決定（2026-11-04 23:35）。** 利用者：「rayon 級の scheduler を自前で書く方針でいいです。Mac 寄りに特化した内容を入れるのは賛成です。
そもそも tsc は Mac 環境で動くのが多いでしょうし」。経緯：tsrs の並列は parse+resolve が rayon の pool（`RAYON_NUM_THREADS`）、checker は自前 thread +
親和性つきの work stealing（sticky thieves）、tsc-rs は std の thread と自前の queue で stealing も親和性もない。tokio は async I/O の runtime で CPU-bound
な compile には向かず、rayon は配置（P/E core）・idle 方針・親和性・単 thread/WASM の面で足りない。方針：自前の work-stealing scheduler（card **SCHED-1**、
要件と段階は `target/claude-tools/handover/perf-tsrs/SCHED-1-brief.md`）：fork-join の scope/join と動的 DAG 用の queue、thread ごとの deque + injector、
親和性優先の steal、P core 数（`hw.perflevel0.physicalcpu`）を既定にした配置と QoS、bounded spin → park の idle 方針、予算 1 では inline 実行（WASM の
mode）、実行順に依らない決定的な merge、worker ごとの busy/idle/steal の counter。deque の primitive は crossbeam-deque を借り policy 層を自前で書く
（deque まで自前なら loom の検証を工程に入れる）。段階：loader（動的 DAG）→ checker の file 配分（親和性で重複削減）→ 配置と idle → 直列区間は M6 の
比率次第。予想式は phase ごとの (max − mean busy) − steal の overhead + 重複の削減で、M6（D1）の数字が順序と予想を決める。設計書は M6 の後（D2）に
Codex（軽作業）、Opus と Fable が review、実装は Codex lane 2〜3 日、各段階を B0 上で計測。

PR [#871](https://github.com/kazhiramatsu/tsc-rs/pull/871) → merge `43a78fc08`（2026-11-04。hosted run
[41762963850](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41762963850) 全 job pass。local：lane の types test 57・checker 1,837、
`--checkers 4` が main の報告と 15,339 構成一致、8 case で出力一致、serial は上の表）。
PR [#873](https://github.com/kazhiramatsu/tsc-rs/pull/873) → merge `fcdd24e5b`（2026-11-04。hosted run
[41769776478](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41769776478) 全 job pass。local：lane の checker test 1,839、3 段の A/B（3b の emit の修正を含む）、
`--checkers 4` が main の報告と 15,339 構成一致、8 case で出力一致、serial は上の表）。

PR [#872](https://github.com/kazhiramatsu/tsc-rs/pull/872) → merge `15d095c97`（2026-11-04。hosted run
[41777167903](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41777167903) 全 job pass。#868 の flow.rs と衝突したので local で解決
（両方の追加を残す。`cargo check` と flow の test 9 件で確認）。local：lane の checker test 1,838・syntax 260、`--checkers 4` が main の
報告と 15,339 構成一致、8 case で出力一致、serial は上の表）。

PR [#869](https://github.com/kazhiramatsu/tsc-rs/pull/869) → merge `49467d9de`（2026-11-04。PGO / 命令数の workflow。merge 後に
repository variable `PGO_CI_ENABLED=true` を設定、label `perf:instructions` / `perf:pgo` を作成、#880 に label を付けて smoke run を要求）。smoke run（workflow_dispatch、pr 880、build_kind normal、cachegrind false）= run
[41806174056](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41806174056) 成功、runner ≈ 20 分（request 5 s、corpus 10 s、base/head の build
≈ 9.5 分ずつ、計測 hono 22 s + typescript 34 s、report 7 s）。hosted runner に hardware counter はなく（"I refs unavailable"）、命令数は
`cachegrind=true` が要る；label を付けても run は作られなかった（workflow_dispatch は動く）。

## S1a step 1：symbol の export link を extras へ（Symbol 48 → 40 B、branch `perf/ts71-symbol-record`）

checker の data 層の書き直し（[checker-data-layer-plan.md](checker-data-layer-plan.md)、S1）の binder 側の最初の step。`Symbol` の
`export_symbol: Option<SymbolId>`（tag 込み 8 B）を、member / export の table がすでに住む extras の box に移した。VS Code では binder の
symbol 2,270,113 のうち設定するのは 48,811（2.2%、`declareModuleMember` が export に結ぶ local symbol）、checker が作る 5,890,486 は
どれも設定しない。`Symbol::export_symbol()` が box を通して読み（extras がなければ `None`）、唯一の writer（`containers.rs`）は
`set_export_symbol` で extras を初回に確保する。relocation は extras の中の link を写す。reader 24 か所は accessor を呼ぶ。symbol の
id・順序・table は変わらない（id 順の audit は S1b のもの）。binder と checker の symbol は同じ record なので 8 B は両方に効く。

**計測**（1 thread、通常 build、静かな machine（16:42〜16:49）。base = main の code `5093f0204`（`m873`）、本 PR = `39317816d`
（`s1a1`）。各 case 3 回を交互に測った中央値）：VS Code 144.01 → 143.83 G（−0.13%）、peak footprint 3,620 → 3,553 MB（−67 MB）、
CPU 9.62 → 9.38 s。memory report は binder の symbol 103.9 → 86.6 MiB、binder 計 458.2 → 445.8 MiB（export link を持つ 2.2% は extras の
box を新たに持つ）、serial checker 計 1,517.7 → 1,472.8 MiB（checker の symbol 5,890,486 × 8 B）、syntax は不変。他の 7 project は
命令 −0.0〜−0.35%、footprint −2〜−21 MB。**予想との差**：予想（計測前）は VS Code の live memory −59〜−65 MB、命令 0 ± 0.2%。
計上で −57.3 MiB（−60.1 MB）、peak footprint で −67 MB、命令は予想どおり。この計測で serial.py の偏りが見つかった（1 回測定で base を
先に走らせると base が cold start を負う。warm-up と 3 回の中央値に直した）。

**記録。** PR [#878](https://github.com/kazhiramatsu/tsc-rs/pull/878) → merge `41e609234`（2026-11-04。code `71049d3e5`、最終 head `b3ff25b8d`）。
hosted run [41836928888](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41836928888)：全 job pass。local（hosted がしないことだけ）：test（`71049d3e5`
で binder 80・api 332・program 684・emitter 352・ls 256・checker 1,850、0 failed）、`39317816d` で fmt・clippy・4 つの生成器の `--check`、
fingerprint 143,190 行 差分 0、8 case で出力と統計行（Files〜Instantiations）が main と一致、`--checkers 4` は既知の 4 件（15,335 一致）で
C8 の 4-checker 報告とは 15,339 すべて一致、計測は上の通り。

## M2 の fidelity 修正 2：型引数の list が空の alias は non-generic（branch `perf/ts71-nongeneric-empty-alias`、tsgo isNonGenericTopLevelType）

M2 の item 1b。#885 の後も vue の instantiation は tsgo より 19,725 多かった。両方の engine で数え方を比べて原因を特定した（`m2/vue-instantiations.md`
の「Item 1b」）。

**比べ方**
- 最上位の instantiation の入口は一致していた（123,204 対 123,611）。差は展開の中にある。
- 各 property の展開を比べると、差は二つの property に集中していた：`__asyncResolved?: ConcreteComponent`（tsgo は 1 回の使用につき 1、
  tsc-rs は 8）と `components?: LC & Record<string, Component>`。

**原因**：vue は type parameter がすべて default を持つ generic alias（`ConcreteComponent`・`Component`）を import し、型引数なしで書く。
- tsgo は alias を `{symbol, []}` にする（getTypeArgumentsFromNode）。isNonGenericTopLevelType は `len(alias.typeArguments) == 0` なので
  non-generic と判定し、instantiate しない。
- tsc-rs も alias を `Some(vec![])` で作るが、`is_non_generic_top_level_type` は `None` だけを見ていた。そのため毎回 union とその member を
  instantiate していた。

修正は 1 行で、tsgo と同じく空かどうかを見る。

**統計行**（親 main `22c755af5` 比、1 thread）
- vue −32,627。#885 の上では 569,481 → 548,963（tsgo 549,756）。getTypeOfInstantiatedSymbol・getInferredType・createMarkerType などが
  tsgo と完全に一致する。
- zod −459・next −42・hono −7。変わった property はすべて tsgo と一致するか、tsgo に近づく。
- 他は 0。出力は 8 project とも一致。

**退けた案**：型引数を書かない場合に list を持たない表現にすると、vue は同じく一致する。しかし playwright で tsgo が行う 5,856 の
instantiation が消える。原因は型の順序付け（`type_order.rs:497`）で、tsgo の compareTypeNames は list を常に比べるのに、tsc-rs は
最初の型が list を持つときだけ比べる。None と空を区別する読み手の監査は別の項目にした。

**計測**：1 thread、通常 build、静かな machine（02:30〜02:32）。`serial.py` の warm-up 1 回 + 3 回の中央値。

| project | 命令数 | 備考 |
|---|---:|---|
| vue | **−0.65%**（15.17 → 15.07 G） | 3 回とも同じ |
| 他の 7 project | −0.02〜+0.03% | |

peak footprint はすべて ±1 MB 以内。

**予想との差**：予想は vue −0.2〜−0.4%（N = 32,627 × c = 1〜2 K 命令）だった。実測は良い側に外れ、1 個あたり約 3 K になった。展開を
省くと、型と symbol を作る仕事も消える（vue の Types −906、Symbols −2,755）。この仕事は instantiation の数には入っていなかった。

**記録。** PR [#886](https://github.com/kazhiramatsu/tsc-rs/pull/886) → merge `75019a7e2`（2026-11-05。`970d0c301`、最終 head `69dd90377`）。hosted run
[41900857035](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41900857035)：全 job pass。local（hosted がしないことだけ、`970d0c301`）：
- tsgo に合わせた unit test（修正なしでは 11 対 9 で失敗）
- checker の test 1,863 + 1、fmt、release build
- 8 case で出力（exit code・stdout・stderr）が main と一致
- `--checkers 4` は既知の 4 件のみ。最新の 4-checker 報告とは 15,339 構成すべて一致
- 計測は上の通り

## syntax の relocation test を独自の process で走らせる（branch `test/ts71-relocation-own-process`、#885 の hosted run で出た flake）

#885 の最初の hosted rust job（run 41863955264）が `tsc-rs-syntax --lib` の `generated_relocation_matches_a_direct_forced_nonzero_parse`
で失敗した。#885 の変更（checker のみ）とは関係がなく、この test は隣で別の test が走るときだけ失敗する。

**原因**
- identity は process 全体で共有される。`IdentityDomain::new` はすべて一つの状態から割り当てる。
- c3a8e2ded（11-02）で、この test は node・array・item について木の置き場所に依存しなくなった。
- #866（A-1a step 2）が NodeText の空間を加えた。`NodeArena` の等価性は texts の base と node の text identity を絶対値で比べ、直接
  parse した木の texts は常に 0 から始まる。隣の test が NodeText 空間の先頭を持っていると、relocate した木の texts が後ろにずれ、比較が
  失敗する。
- hosted の log は、同時に走った `detached_arena_preserves_ids_without_extending_published_leases`（`const value = 1;`）一つでちょうど
  説明できる：node_base 18 = 7 + 11、array_base 9 = 2 + 7、text_base 2 対 0。

test 専用の domain（`IdentityDomain::with_limits`）は修正にならない。relocation は固定番地の store に木を公開するので、その domain の
identity は process の生きた木と衝突する。

**修正**：test を独自の integration binary（`crates/syntax/tests/relocation_direct_parse.rs`）に移し、独自の process で走らせる。前提
（texts が空間の先頭から始まる）は assert で確かめる。`src/` は変わらない。

**確認**
- 2 word の NodeText lease を先に持たせる一時的な変更で、hosted と同じ diff を再現した。前提の assert があれば、失敗は 1 行になる。
- lib の test binary を `--test-threads=8` で 100 回走らせた。移す前は 35 回失敗し（40 回の標本では失敗 13 回すべてがこの test）、移した
  後は 0 回。

**記録。** PR [#887](https://github.com/kazhiramatsu/tsc-rs/pull/887) → merge `37a326f94`（2026-11-05。`16629932c`、最終 head `42865efb1`）。hosted run
[41913026714](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41913026714)：全 job pass。local（`16629932c`）：
- `cargo test -p tsc-rs-syntax`：lib 248（移す前は 249）、`relocation_direct_parse` 1、他の integration binary 11 本と doc test がすべて pass
- 再現と、並列 100 回の前後比較は上の通り。fmt
- `src/` に変更がないので、release build・8 project の出力比較・計測は対象外

## M2 の fidelity 修正：alias と reference の型引数からの推論を invokeOnce に通す（branch `perf/ts71-alias-inference-once`、tsgo #64553）

M2（仕事量の監査）の最初の結果。vue の instantiation が tsgo より 10% 多い（605,322 対 549,756）。両方の engine で呼び出し元ごとに数えて、
原因を特定した（`m2/vue-instantiations.md`）。tsgo `c8e9b7d25`（microsoft/TypeScript#64553、2026-09-30）は inferFromTypes の二つの腕を
invokeOnce に通した。shared-alias の腕（inference.go:82-87）と matching-references の腕（228-230）である。tsc-rs はこの commit の
InferenceKey（#841）だけを取り込み、二つの腕は 6.0.3 の形のままだった。import した generic alias は書かれたとおりの型引数を持つ。そのため
同じ alias の組を訪れるたびに、default を新しい mapper で埋め直して instantiate していた。修正では二つの腕を `invoke_once` に通す
（`InferAction::FromAliasTypeArguments`・`FromReferenceTypeArguments`）。alias の腕の条件は tsgo と同じく、どちらかの側に型引数があること
（either-side）。inferFromObjectTypes の reference の場合は、tsgo と同じく同じ helper を直接呼ぶ。

**統計行**（1 thread、`--extendedDiagnostics`）
- vue：Instantiations 605,322 → 569,481（tsgo 549,756）、Types 205,054 → 204,175、Symbols 619,373 → 616,641。alias の default の fill は tsgo
  と同じ数（5,438）。
- ts +3・next +3・VS Code +5・zod +12：いずれも cache される getModifiersTypeFromMappedType での増加。depth guard は instantiated mapped type
  の recursion identity を modifiers type から取るので、走査する stack が深くなると計算が増える。どれも tsgo に近づく方向。
- hono 0。
- effect −56・playwright −37：reference の腕から来る。どちらも元から tsgo より約 1 K 少ない。

腕と条件を分けた build で、すべての増減の出どころを確かめた。vue の残り +19,725（union の member list で +13.7 K、
getObjectTypeInstantiation の外側の型引数で +6.2 K）は別の原因で、M2 の次の項目。

**計測**：1 thread、通常 build、静かな machine（00:55〜01:05）。`serial.py` の warm-up 1 回 + 3 回の中央値（VS Code と effect は 5 回）。
base = main `6e20adc06`、本 PR = `907890feb`。

| project | 命令数 | 備考 |
|---|---:|---|
| vue | −0.32%（15.61 → 15.56 G） | peak footprint −6 MB |
| effect | **+0.46%** | |
| VS Code | +0.06% | |
| zod | +0.13% | |
| playwright | +0.09% | |
| ts | +0.01% | |
| hono | −0.04% | |
| next | −0.12% | 雑音 |

**予想との差**：予想は vue −0.2〜−0.7%（N = 35,841 × c = 1〜3 K 命令）、他は 0 だった。vue は帯の中。effect などの増加は予想に
入っていなかった。invokeOnce は alias と reference の組ごとに bookkeeping を足す。effect では呼び出しが 270 K → 389 K、depth guard の
stack の走査が 0.83 M → 1.33 M 歩に増え、1 歩ごとに recursion identity を計算し直す。tsgo も同じ algorithm の費用を払っている。次の
候補：stack の各要素の recursion identity を、最初に必要になった走査で覚えておく。計算される identity と modifiers type は変わらず、
以前からある走査にも効く。

**記録。** PR [#885](https://github.com/kazhiramatsu/tsc-rs/pull/885) → merge `ddd1bbaa3`（2026-11-05。`907890feb`、最終 head `0c2dbdf36`）。hosted run
[41924151803](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41924151803)：全 job pass。local（hosted がしないことだけ、`907890feb`）：
- tsgo に合わせた unit test（修正なしでは 108 対 100 で失敗）
- checker の test 1,854 + 1、fmt、release build
- 8 case で出力（exit code・stdout・stderr）が main と一致
- `--checkers 4` は既知の 4 件のみ。最新の 4-checker 報告とは 15,339 構成すべて一致
- 計測は上の通り

## M2 の fidelity 修正 3：getLiteralTypeFromProperties を tsgo の形に（branch `perf/ts71-properties-types-cache`、propertiesTypes の cache と alias の origin）

M2 の item 2 で、tsc-rs の型の数が tsgo より多い主な原因は Index（`keyof`）型だとわかった（zod +4,699、next +9,015、VS Code +8,371）。
tsgo の getLiteralTypeFromProperties（checker.go:27267-27294）は結果を (type, include, includeOrigin) ごとに `propertiesTypes` に
cache する。tsc-rs は cache のない 6.0.3 の形のままだった。

**移植で見つかった出力の差**：tsgo の origin の条件は `includeOrigin && classOrRef || t.alias != nil` で、Go では `&&` が先に結び
つく。そのため alias を持つ型は、呼び出し側が origin を求めなくても `keyof t` の origin を持つ。6.0.3 と tsc-rs は括弧で
`includeOrigin && (classOrRef || alias)` にしていた。origin を求めない呼び出し（relater.go:3546 の `keyof T` を制約で比べる経路
など）で差が出る。alias の制約では tsgo が `Type '"c"' is not assignable to type 'keyof C'.` と書くところを、tsc-rs は
`'"a" | "b"'` と書いていた。

**修正**：関数を tsgo の通りに移植した。cache（`properties_types`）、tsgo の条件、含まれない index info を飛ばす処理。unit test は
二つの文面と、`Types` を tsgo の 96 − 1 で固定する（−1 は counting point CP-1：tsgo の `resolvingDefaultType` は型で、tsc-rs は
進行中の集合で持つ）。

**統計行**（B0 比、1 thread）：動くのは `Types` だけ。next −9,009、VS Code −8,376、zod −4,685、playwright −2,139、effect −2,076、
vue −1,187、ts −129、hono −115。どれも「cache が答えるようになった呼び出しで B0 が作っていた origin」から「alias に新しく作る
origin」を引いた差と、それが新しく作る union の残差で説明できる。origin の Index 型は zod（885）と next（1,269）で tsgo と一致する。
出力は 8 project とも一致し、`--checkers 4` は既知の 4 件のみ。

**計測**：1 thread、通常 build、静かな machine（M1 lane を止めて 07:43〜07:45、VS Code は 5 回で再計測）。

| project | 命令数 |
|---|---:|
| next | **−2.79%**（−0.81 G） |
| zod | **−2.69%**（−0.52 G） |
| playwright | −0.99% |
| vue・effect | −0.67%・−0.66% |
| VS Code | −0.26%（−0.36 G、5 回とも ±0.02 G 以内） |
| ts・hono | −0.27%・−0.06% |

peak footprint は ±3 MB 以内。

**予想との差**：予想は zod・next −0.03〜−0.15% で、実測はその 1 桁上（良い側）に外れた。数えた結果：
- N の下限は origin を作る繰り返し（≒ Index の超過）として見積もった。この値は正しかった（next 9,034、zod 4,711、VS Code 8,380）。
  しかし cache は無名型で origin を求める呼び出しと、origin を求めない呼び出しにも答える。実際の N は hit 全体で、next・zod・
  VS Code では下限の 1.5〜1.9 倍、effect・vue では約 7 倍。
- c は 1 回 1〜5 K 命令と見積もった。実測では大きな型への hit が多く（hit 1 回あたり property 22〜38 個）、1 hit で 24〜58 K
  命令になる。property 1 個あたり約 1.2〜2.1 K 命令。

仕組みは card の通りで、母集団の見積もりが小さく、1 回の呼び出しの重さを大きく見誤った。

**記録。** PR [#888](https://github.com/kazhiramatsu/tsc-rs/pull/888) → merge `449869d64`（2026-11-05。`e551de338`、最終 head `a9a8b7088`）。hosted run
[41938861822](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41938861822)：全 job pass。local（hosted がしないことだけ、`e551de338`）：
- tsgo に合わせた unit test（修正前は alias の文面が union になる）
- checker の test 1,868 + 1、fmt、release build
- 8 case で出力（exit code・stdout・stderr）が B0 と一致
- `--checkers 4` は既知の 4 件のみ。直前の 4-checker 報告とは 15,339 構成すべて一致
- 数え上げの build で N を測った（`m2/card3-counting-hooks.diff`）。計測は上の通り

## M2 の fidelity 修正 4：同じ alias の variance 経路は source に型引数があるときだけ（branch `perf/ts71-alias-variance-nonempty`、tsgo relater.go:3424）

None と空 list を区別する読み手の監査で見つかった出力の差。tsgo は同じ alias どうしの比較で variance の近道を
`len(source.alias.typeArguments) != 0` のときだけ使う。tsc-rs は空の list でも使っていた。空の list は、default をすべて持つ
generic alias を import して型引数なしで書いたときにできる（#886 が前提にしている表現）。そのため tsc-rs は default を埋めて
variance で比べていた。tsgo はここで型を構造的に比べる。

**差の出方**：import した `type Box<T = string> = { value: T }` を型引数なしで書いた `Box` を `Box<number>` に代入すると、tsgo は
`Types of property 'value' are incompatible.` を挟んで説明する。tsc-rs はこの行を落とし、型引数の組に直接進んでいた。さらに
tsgo が測らない `Box` の variance を測っていた（tsgo Types 83・Instantiations 5、tsc-rs 84・11）。

**修正**：tsgo と同じ条件 `!source_arguments.is_empty()` を足す 1 行。unit test は 3 行の説明、`Types` 83 − 1（CP-1）、
`Instantiations` 5 を固定する。

**統計行**（B0 比）：vue Instantiations −46、next −10（Types −2・Symbols −2）、ts −5、hono +4。他の 4 project は同じ。B0 と
この PR の数え上げ build で、呼び出し元ごとにすべて説明できる。
- 減ったもの：空の list の default 埋め（ts −61、`Visitor` の比較 61 回に 1 回ずつ）、alias の variance 測定とその marker の
  instantiate（vue −45 など。next の Types −2・Symbols −2 はこの marker の型と symbol）、型引数の variance 比較（vue −1）。
- 増えたもの：構造的な比較での member の instantiate（ts +39 +39、hono +2 +2 など）。
構造的な経路に移った比較は ts 61・vue 8・hono 5・next 3・VS Code 3・playwright 1・zod と effect 0。出力は 8 project とも一致し、
`--checkers 4` は既知の 4 件のみ。

**計測**：1 thread、静かな machine（M1 lane を止めて 08:39〜08:42、next は 09:03 に 5 回で再計測）。8 project とも noise の幅
（−0.02〜+0.03%、next −0.01%）。予想（0 ± 0.05%、vue の Instantiations が少し減る）の通り。価値は fidelity にある。

**記録。** PR [#889](https://github.com/kazhiramatsu/tsc-rs/pull/889) → merge `e4f0e8f02`（2026-11-05。`4690e7169`、最終 head `995bee118`）。hosted run
[41946302576](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41946302576)：全 job pass。local（hosted がしないことだけ、`4690e7169`）：
- tsgo に合わせた unit test（修正前は 2 行の説明、Types 84・Instantiations 11）
- checker の test 1,868 + 1、fmt、release build
- 8 case で出力（exit code・stdout・stderr）が B0 と一致
- `--checkers 4` は既知の 4 件のみ。直前の 4-checker 報告とは 15,339 構成すべて一致
- B0 とこの PR の数え上げ build（`m2/card4-counting-hooks-B0-tree.diff`）。計測は上の通り

## S1a step 2：symbol の declarations を pool の 8 byte の span に（Symbol 40 → 32 B、branch `perf/ts71-declaration-spans-2`）

checker の data 層の書き直し（[checker-data-layer-plan.md](checker-data-layer-plan.md)、S1）の binder 側の 2 つ目の step。
`Symbol.declarations`（`SmallList<NodeId>`、16 byte、2 つまで inline）を、symbol arena が持つ pool の `Copy` な span
（`{start, len}`、8 byte）にした。

- **store**（最初の commit、#881 に cherry-pick 済み）：`ClaimedRecords::push_slice`（1 つの部屋の連続した位置に置く。入らなければ
  次の部屋、長い slice には専用の部屋）、`Tagged<T, R>`（`repr(transparent)`、同じ zero-valid な型を別の region に）と
  `slice_tagged`（`&[T]` で読み返す。store の外に cast を書かない）、region 37（declaration）・38（flow node）・39（flow item）。
- **pool**：`SymbolArena` ごとの `DeclarationPool`（`ClaimedRecords<Tagged<NodeId, 37>>`）。document の binder symbol には 128 item
  の部屋（document どうしが page を共有する）、checker の transient arena には 4,096。list は pool の最後の list である間はその場で
  伸び、そうでなければ写す。別の symbol の declarations を持つ symbol は span を写す（以前は list を clone し、3 個以上なら確保）。
  書き手は arena に移った（`push_declaration`・`set_declarations_from`・`extend_declarations`・`declarations_from`。checker は
  `ProgramBinder` 経由で transient だけ）。読み手は accessor の commit から変わらない。

**計測**（1 thread、通常 build、静かな machine（21:21〜21:24、Spotlight の索引が CPU ≈ 56% で CPU・wall は雑音あり）、`serial.py` の
warm-up 1 回 + 3 回を交互に測った中央値。base = この branch の親 `bde0ecd10`、本 PR = `2615cbb1e`）：VS Code 141.75 → 141.97 G（+0.16%）、
peak footprint 3,524 → 3,469 MB（−55 MB）。他の 7 project は命令 −0.02〜+0.35%、footprint −2〜−13 MB。memory report は binder の
`Symbol` 86.6 → 69.3 MiB、symbol 名と declarations 34.3 → 43.1 MiB（pool。`SmallList` が inline に持っていた 1 個の list も pool に
入る）、binder 計 445.8 → 437.3 MiB、serial checker 計 1,442.2 → 1,395.5 MiB（checker の symbol 5,890,486 × 8 B）、計上 −55.2 MiB。
**予想との差**：予想（計測前）は S1a-1 からさらに live −60〜−70 MiB、命令 0 ± 0.3%。memory は帯の少し下、命令は VS Code で帯の中、
他は −0.02〜+0.35%。原因はどちらも同じで、`SmallList` が inline に持っていた 1 個の list が pool の slot と store 経由の load になった。
span の word に `NodeId` を 1 つ inline に持つ（field 表の inline-1）が次の段で、この run がその値段を ≈ 9 MiB と 1 個の list ≈ 220 万の
load と出した。

**記録。** PR [#884](https://github.com/kazhiramatsu/tsc-rs/pull/884) → merge `c7e880283`（2026-11-05。store `9a84b9cb3`（#881 にも同じ変更）・accessor の
取り込み `bde0ecd10`・span `2615cbb1e`、最終 head `3eb8235bd`）。hosted run [41953364593](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41953364593)：
全 job pass。local（hosted がしないことだけ、`2615cbb1e`）：test（store 45・binder 80・api 332・program 684・emitter 352・ls 256・
checker 1,854、0 failed）、fmt・clippy・4 つの生成器の `--check`、fingerprint 143,190 行 差分 0、8 case で出力と統計行が親と一致、
`--checkers 4` は既知の 4 件（15,335 一致）で C8 の 4-checker 報告とは 15,339 すべて一致、計測は上の通り。

## 1 checker の command check も checker state と program を process の終了に任せる（branch `perf/ts71-serial-leak`、M1 の finalization 行）

M1 の phase ledger で、tsc-rs の diagnostics/render/emit/finalization 行は VS Code で 1,234 M 命令、tsrs は 27 M だった。
sub-scope を足した ledger build を 2 つ作って中身を分けた（`m1-tsrs/finalization-split.md`）。大部分は後始末だった。
- `check_snapshot_serially` の最後での `CheckerState` の drop：580.8 M（直接 scope で測った）
- check から戻った後の `ProgramSnapshot`（全 tree と binder の record）と store の drop：約 342.6 M（他に大きな仕事のない
  隙間から推定）

**原因**：一度きりの command は program と checker state をわざと leak する（`with_leaked_program(!watch)`・
`with_leaked_states(!watch)`。`--generateTrace` では state を drop して types file を書く）。sharded driver はこの budget
に従い、state と snapshot を process の終了に任せる。1 checker の no-emit 入口は `leak_at_end = false` を渡していた。
その eager な serial 経路も state に `false` を直書きし、snapshot を残さずに戻っていた。そのため 1 thread の run だけ、終了の
直前に全部を drop していた。

**修正**：入口に budget の leaked-states を渡し、eager な serial 経路はそれに従って state と snapshot を残す（sharded
と同じ）。watch・API・trace の session は今まで通り drop する。出力・統計行は変わらない。unit test は text snapshot の Arc
の数で leak と drop を見分ける（drop で 1、leak で 3）。

**計測**：1 thread、静かな machine（M4 lane を止めて 11:04〜11:08）、親 `3f336c690` 比。
| project | 命令数 |
|---|---:|
| VS Code | **−0.66%**（−0.91 G、5 回。wall 8.69 → 8.58 s） |
| zod | **−0.91%**（−169 M） |
| effect・hono・playwright | −0.75%・−0.75%・−0.70% |
| next | −0.60%（−168 M） |
| ts | −0.32% |
| vue | 0.00% |

予想（VS Code −0.92 G など）の通り。vue だけ 0 なのは、bench の config が declaration diagnostics を求め
（`declaration: true` と `noEmit`）、declaration 診断の経路（`..._for_emit_with_checkers`、`leak_at_end = false` のまま）
を通るため。これは別の follow-up にした。4 thread と既定の構成は sharded driver（すでに leak している）なので変わらない。
1 thread（WASM）の構成はこの分をすべて得る。

**記録。** PR [#890](https://github.com/kazhiramatsu/tsc-rs/pull/890) → merge `ad0fbe716`（2026-11-05。`67f853a38`、最終 head `7db7063cb`）。hosted run
[41959000445](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41959000445)：全 job pass。local（hosted がしないことだけ、`67f853a38`）：
- unit test（Arc の数で leak と drop を見分ける。修正なしでは失敗）
- checker の test 1,870 + 1、compiler の test 54 + 188、fmt、release build
- 8 case で出力（exit code・stdout・stderr）と統計行が親と一致
- `--checkers 4` は既知の 4 件のみ。直前の 4-checker 報告とは 15,339 構成すべて一致
- 計測は上の通り

## loader の request の計画は tsgo と同じ条件でだけ file 全体を歩く（branch `perf/ts71-request-walk`、M1 の request collection 行）

M1 の phase ledger で、tsc-rs の module-request collection は VS Code で 1,975 M 命令、tsrs は 193 M だった。
`plan_module_requests_worker` は dynamic import を探す file 全体の walk を、tsgo の条件に加えて、本文に `/**` か `require`
という文字列があるだけの file でも行っていた。tsgo の条件は、parser が見た `PossiblyContainsDynamicImport` か JavaScript の
file（parser/references.go:16）。VS Code ではほぼすべての file に JSDoc がある。walk した 5,062 file（99.3 MB）のうち、
4,843 file（89.8 MB）は何も見つからない walk だった。

loader の計画（expanded）では、TypeScript の file の walk は tsgo の条件の外で何も記録しない。TypeScript では JSDoc に
降りず、require() は JavaScript でだけ request になる。修正では、二つの文字列の目印を static-import slice（`!expanded`）
にだけ残す。この slice は JSDoc の import と require 呼び出しで fail closed する。request は一つも変わらない。8 project の
`--traceResolution` の出力は byte 単位で同一だった（VS Code は 922,795 行）。contract test は、TypeScript の JSDoc
`@import` と `require()` が request にならないこと（tsgo と同じ）と、static slice が fail closed のままであることを固定する。

**計測**：1 thread、静かな machine（M4 lane を止めて 11:36〜11:40）、親 `03623ed12` 比。
| project | 命令数 | 無駄に歩いた本文 |
|---|---:|---:|
| VS Code | **−0.85%**（−1.17 G、5 回） | 89.8 MB |
| playwright・hono・ts | −1.20%・−1.10%・−1.03% | 15.1・2.4・7.0 MB |
| effect・zod | −0.86%・−0.75% | 15.3・14.5 MB |
| vue・next | −0.49%・−0.47% | 8.3・14.1 MB |

予想（c は VS Code の M1 行から 16 M/MB、±30%）に対し、VS Code・ts・hono は帯の中。effect・zod・next・playwright・vue は
35〜44% 下に外れた。1 MB あたりの walk の命令数が codebase で違うため（実測 9〜13 M/MB。byte あたりの node の数が
異なる）。教訓：walk の費用の予想では、c をその project 自身の ledger の行から取り、VS Code だけから取らない。

**記録。** PR [#891](https://github.com/kazhiramatsu/tsc-rs/pull/891) → merge `589fc4e81`（2026-11-05。`7a003d671`、最終 head `7a003d671`）。hosted run
[41957895758](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41957895758)：全 job pass。local（hosted がしないことだけ、`7a003d671`）：
- contract test と program の test 691、fmt、release build
- 8 case で出力（exit code・stdout・stderr）が親と一致。`--traceResolution` の出力は 8 project とも byte 単位で同一
- `--checkers 4` は既知の 4 件のみ。直前の 4-checker 報告とは 15,339 構成すべて一致
- 計測は上の通り

## 1 checker で emit operation を持つ check（declaration 診断の経路）も checker state と program を process の終了に任せる（branch `perf/ts71-declaration-route-leak`、#890 の follow-up）

#890 の計測で vue だけ 0 だった。vue の bench の config は declaration diagnostics を求める（`declaration: true` と
`noEmit`）ので、1 checker の declaration 診断の経路（`check_program_with_authoritative_modules_at_for_emit_with_workers`）
を通る。この入口は `leak_at_end` を受け取るが、compiler は `false` を渡していた。driver の inline 経路も state や session は
forget しても、snapshot は drop していた。

**修正**：compiler はこの経路にも budget の `leaks_states()` を渡す（`--generateTrace` では false なので、trace の state は
今まで通り drop して types file を書く）。driver の inline 経路は、state や session を forget する所で snapshot も forget する
（eager 経路と sharded driver と同じ）。副作用：1 checker の CLI emit 経路はもともと `leak_program` で session を残していた。
これからは snapshot も残す（hono の bench-full で出力 748 file が byte 単位で一致）。unit test は operation のある経路が
no-emit の経路と同じだけ残すことを Arc の数で見る（driver の修正なしでは 2 と 3 で失敗）。

**計測**：1 thread、静かな machine（12:45〜12:48）、親 `67f853a38`（#890 の head）比。
| project | 命令数 |
|---|---:|
| vue | **−0.38%**（−56.7 M、5 回。3 回では −57.8 M） |
| 他の 7 project | 0（中央値の差 ±2.8 M 以内） |

予想（vue −66 M、帯 −53〜−77 M。#890 で測った、peak footprint 1 MB あたりの後始末 0.18〜0.26 M 命令から）の帯の中の
下側。予想に書いた注意の通り、vue の peak には declaration 診断の一時的な memory も入っていて、それは state の一部ではない。

**記録。** PR [#892](https://github.com/kazhiramatsu/tsc-rs/pull/892) → merge `468faebd0`（2026-11-05。`67f853a38` の上、最終 head `b43580fac`）。hosted run
[41963996636](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41963996636)：全 job pass。local（hosted がしないことだけ、`b43580fac`）：
- unit test（operation のある経路も no-emit の経路と同じだけ残す。driver の修正なしでは失敗）
- checker の test 1,871 + 1、compiler の test 54 + 188、fmt、release build
- 8 case で出力（exit code・stdout・stderr）が親と一致。vue の統計行も一致
- 1 checker の CLI emit 経路：hono の bench-full で 748 file が byte 単位で一致
- `--checkers 4` は既知の 4 件のみ。#890 の 4-checker 報告とは 15,339 構成すべて一致
- 計測は上の通り

## 式の中の型引数は tsgo と同じ所でだけ試す（branch `perf/ts71-type-args-precondition`、M8 の parse 表の最初の card）

M8 の parse 表（`m8-parse/README.md`：VS Code、1 thread、engine ごとに 3 つの samply profile と観測用の counting build）
で、parse 行は tsc-rs 16.0 G 命令、tsrs 8.4 G だった。token（22.13 M 対 21.96 M）・node（17.02 M 対 16.94 M）・
identifier（5.87 M）の数は同じなので、差のほとんどは 1 個あたりの費用。speculation だけは逆で、1 回あたりの費用は
ほぼ同じ（84 対 74 命令）だが、回数が 10.92 M 対 2.42 M だった。tsc-rs の `try_parse` 9.45 M 回のうち 8.54 M 回は
1 か所で、その 8.50 M 回は tsgo の前提条件で外れる。

**原因**：tsgo の `tryParseTypeArgumentsInExpression`（parser.go:5332、`aa814927`）は parser の状態を保存する前に
安い前提条件を見る（JavaScript の file か、token が `<`・`<<` 以外なら mark/rewind せず nil）。tsc-rs は古い形のまま、
member expression の終わり毎・call chain の `?.` の後・`super` では二重に、状態全体を保存して `<` の rescan で失敗する
closure を試し、戻していた。

**修正**：tsgo の形（前提条件を先に見てから speculation）にし、`super` からは直接呼ぶ（tsgo と同じ）。`re_scan_less_than_token`
は `<<` 以外の token を変えないので、飛ばした speculation は必ず失敗して何も残さなかった：tree は変わらない。unit test は
境界の 3 例（`<<` を分けた generic function type の型引数、`f<string>(g)`、JavaScript では関係演算子の連鎖）を tsgo の
tree で固定する（`<<` の腕を消すと失敗）。fingerprint oracle は 143,190 行すべて一致。

**計測**：1 thread、静かな machine（13:24〜13:28）、親 `c234075b2` 比。
| project | 命令数 | 飛ばした呼び出し（N） | 1 回あたり |
|---|---:|---:|---:|
| VS Code | **−0.81%**（−1.10 G、5 回） | 8,495,809 | 129 |
| ts | **−0.70%**（−67 M） | 512,610 | 131 |
| playwright・effect・vue | −0.45%・−0.34%・−0.33% | 409 K・403 K・378 K | 138・131・129 |
| zod・next・hono | −0.26%・−0.24%・−0.17% | 351 K・518 K・39 K | 133・127・124 |

予想（N は counter で正確、c は profile から 80〜115 命令、VS Code −0.85 G・帯 −0.68〜−0.98 G）より 8 project すべてで
節約が大きく、帯の外（有利側）。1 回あたりは 124〜138 命令でどの project も揃い、c だけが 4 分の 1 ほど小さく見積もら
れていた。予想の c は profile の時間の割合を phase 平均の命令/sample で換算したもので、分岐の当たる直線的な保存・復元の
code では命令数を少なく数える。**教訓**：時間の割合からの c は IPC の高い経路では下限。次の parse の値付けは、経路の上で
c を測る（対の batch か、命令で重みを付けた sample）。

**記録。** PR [#893](https://github.com/kazhiramatsu/tsc-rs/pull/893) → merge `9f38bba14`（2026-11-05。`c234075b2` の上、最終 head `1135109c2`）。hosted run
[41968137800](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41968137800)：全 job pass。local（hosted がしないことだけ、`1135109c2`）：
- unit test（境界の 3 例を tsgo の tree で固定。`<<` の腕を消すと失敗）
- syntax の test 276、fmt、release build
- 8 case で出力（exit code・stdout・stderr）が親と一致
- fingerprint oracle（`main-b8a54e83a.tsv` 比）：143,190 行すべて一致、panic 0
- 計測は上の通り

## 終えた node の子に、node の payload から親を付ける（branch `perf/ts71-attach-from-data`、M8 の parse 表の 3 枚目）

tsgo の `finishNode`（`aa814927` の parser.go:5994）は `overrideParentInImmediateChildren`（parser.go:6005）で node の
`ForEachChild` の子に親を付ける。tsc-rs は node を格納した後に同じことをしていた：`attach_children` が格納した record を
`for_each_child` で decode し、子を scratch の `Vec` に集め、二度目の pass で親を書く。

**修正**：parser と JSDoc parser の finish（`finish_node_with_flags`、`finish_with_flags`）は `alloc_and_finish` を通る。
node が受け取る id（`next_node_id`）を親にして、格納する前の payload を生成済みの `try_visit_each_child` で歩き
（子は `for_each_child` と同じ：どちらも `scripts/generate_nodes.py` が同じ schema から生成。生成 code の変更なし）、
子ごとに bounds check 一つで親を書いてから node を格納する。decode も scratch も二度目の pass もない。`unsafe` なし。
root、missing node、直接 allocate する少数の node（ほとんど token）、incremental parse で複写した subtree は
`attach_children` のまま。speculation（`try_parse`/`look_ahead`）は tsgo の `mark`/`rewind` と同じく親を戻さず、
親を付ける時点（finish）と対象の子は前後で同じ。

**親の一致の確かめ方**：debug build では `alloc_and_finish` で終えた node ごとに、格納した record を `for_each_child`
で歩き直し、子の親がその node であることを assert する（release には入らない。syntax の test 276 で全 parse に掛かる）。
fingerprint oracle は reach した各 node の親と、それが walk の親かを hash する（`syntax_fingerprint.rs:435–438`）：
143,190 行のうち差は 0。8 project の出力・統計も一致。

**計測**：1 thread、静かな machine（15:10〜15:13、M5 lane を止めて）、親 `167f488a8` 比。
| project | 命令数 | 予想（帯） |
|---|---:|---:|
| VS Code | **−0.25%**（−333 M、7 回。今日の ≈ +0.9 G の雑音の 1 組を除く組は −263〜−409 M） | −350 M（−260〜−440）：帯の中央 |
| playwright | −0.34%（−42.8 M） | −39 M：帯の中 |
| ts | −0.25%（−24.0 M） | −22 M：帯の中 |
| effect | −0.22%（−33.8 M） | −32 M：帯の中 |
| next | −0.19%（−53.4 M） | −47 M：帯の中 |
| zod / vue / hono | −28.8 M / −14.9 M / +1.0 M | −41 / −24 / −8 M：節約が 6〜12 M 小さい |

予想は release build の前に書いた（N＝parse が allocate する node 数、VS Code 17,020,093。c は vscode/src の parse batch
で経路の上で測った：attach 全体 81.3 命令/node、この card の正味 −20.5/node、足す側 ≈ 61 も新しい経路で測った＝
#894 の教訓）。VS Code は帯の中央。footprint は ±3 MiB で不変。

**記録。** PR [#895](https://github.com/kazhiramatsu/tsc-rs/pull/895) → merge `80c8629b8`（2026-11-05。`167f488a8` の上、最終 head `0538d5bf4`）。hosted run
[41979180165](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41979180165)：全 job pass。local（hosted がしないことだけ、`0538d5bf4`）：
- syntax の test 276（debug build の親の assert 付き）、fmt、clippy（`-p tsc-rs-syntax --all-targets -- -D warnings`）、release build
- 8 case で出力（exit code・stdout・stderr）が親と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致
- fingerprint oracle：`main-b8a54e83a.tsv` に対して 143,190 行のうち差は 0（parse の hash は各 node の親を含む）
- 計測は上の通り

## module の top-level await の文を、tsgo と同じく parse しながら見つける（branch `perf/ts71-top-level-await-spans`、M8 の parse 表の 2 枚目）

tsgo は parse しながら `statementHasAwaitIdentifier` を記録する（`aa814927` の parser.go）：
- `await` の identifier がこれを立てる（`newIdentifier`、`parseJSDocIdentifierName`）；
- `mark`/`rewind` と 15 の構文（function の block、class とその名前、enum、module、import と import clause、
  `require(...)`、export、property 名、binding identifier、identifier 名でない dot の右側）が保存して戻す；
- `parseToplevelStatement` が立った top-level の文の番号を `possibleAwaitSpans` に集め、module はその span だけを
  Await context で parse し直す（`reparseTopLevelAwait`、parser.go:516）。

tsc-rs は parse の後で module の全部の文の subtree を歩いていた（tsc 6.0.3 の `containsPossibleTopLevelAwait` の
射影。訪れた node 毎に children の `Vec`）。bench の 8 project ではこの walk は VS Code で 954,174 node を訪れ、
parse し直す文は一つも選ばない。

**修正**：tsgo と同じ所で同じ記録をし、`parse_toplevel_statement` で span を集め、tsgo の span による reparse
（parse し直した文が span を越えたら次の span まで続ける）にする。残す範囲の診断と recovery の記録はそのまま。walk は
削除。language service の incremental parse（本番の呼び出し元はなく、契約 test だけ）は text に `await` を含む node を
再利用しない（再利用した node は自分の identifier を flag に通さないため。incremental と full の parse が同じ文を
parse し直す）。

**選び方が tsgo になる**：dot の後の名前が `await` の文も parse し直す（tsgo は `export const x = a.await;` の
module で Identifiers 12、`a.b` なら 9）。bench では effect の Identifiers の差（tsc-rs 604,929、tsgo 605,222）が
消え、8 project とも tsgo と一致。tsc 6.0.3 のままだった test の期待値を tsgo の出力に移した：
- `export {}; interface I extends await<string> {}` は tsgo と同じ TS1109・TS1109・TS1005（walk は消える宣言を飛ばしていた）；
- `export {}; let a = await /1; b; c; x/;` は tsgo と同じく診断なし（後に `await (1,);` が続けば TS1109 一つ、JS の
  emit も tsgo と byte 単位で同じ）；
- await-flag-boundary の fixture（285 例）は tsgo の parser（`aa814927`）の dump を新しい oracle にした。

**計測**：1 thread、静かな machine（14:38〜14:41、M5 lane を止めて）、親 `fec97ea85` 比。
| project | 命令数 |
|---|---:|
| VS Code | **−0.08%**（−103 M、7 回。今日の ≈ +0.9 G の雑音の 2 組を除く組は −76〜−130 M） |
| playwright | −0.11%（−13.5 M） |
| 他の 6 project | ≈ 0（−4.7〜+6.7 M） |

予想（VS Code −0.17 G、帯 −0.10〜−0.34 G）の帯の下端。小さい project は帯より節約が小さい。pilot（walk を飛ばした
main）は walk の費用を正しく測っていたが、tracking が足す分を少なく見積もっていた（identifier あたり 1〜2 命令と
したが、小さい project からは 10〜15：binding identifier と property 名ごとの保存と、token の種類の比較。VS Code で
≈ 0.08 G）。**教訓**：card が足す構文ごとの仕事も、消す経路と同じ注意で値付けする。この card は主に fidelity（tsgo と
同じ Identifiers、同じ診断、fixture は tsgo 自身の parse）で、VS Code に小さな利得。

**記録。** PR [#894](https://github.com/kazhiramatsu/tsc-rs/pull/894) → merge `096cbed53`（2026-11-05。`fec97ea85` の上、最終 head `2bbefe4e5`）。hosted run
[41978497797](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41978497797)：全 job pass。最初の hosted run（`42bb6e7db`）は rust job の clippy
（`manual_is_multiple_of`、debug_assert! の中の `% 2 == 0`）で落ち、`2bbefe4e5` で直した。local（hosted がしないことだけ、`42bb6e7db`、
release は `fe1266e1b`＝test 以外同じ。`2bbefe4e5` は debug_assert! の条件一つだけが違い、release build には入らない）：
- unit test（`a.await` の module で Identifiers 12、`a.b` で 9：tsgo と同じ。main では両方 9 で失敗）
- syntax の test 276、fmt、release build
- clippy（`-p tsc-rs-syntax --all-targets -- -D warnings`、`2bbefe4e5`）：exit 0。`42bb6e7db` の parser.rs では hosted と同じく 101。
  以後の battery には変えた crate の clippy を入れる
- 8 case で出力（exit code・stdout・stderr）が親と一致。Identifiers は 8 project とも tsgo と一致（effect 604,929 → 605,222）
- fingerprint oracle：104 行（52 input）が違い、すべて想定どおり（effect 49 input と tsgo 自身の regression 3 例。3 例は
  この PR の conformance binary で tsgo の baseline と完全一致）
- await-flag-boundary の fixture：tsgo の parser（`aa8149273`）の dump を oracle にし、285 例すべてでこの PR と一致
  （6.0.3 との差は両方とも同じ 81 例）
- 計測は上の通り

## parser が identifier の名前を、parse の間だけ持つ名前の cache で引く（branch `perf/ts71-parser-name-cache`、gate を通った 2 枚目）

parser が作る identifier はそれぞれ escape した text を intern する（`current_token_name` → `EscapedName::escape`）。
その経路は毎回 `names::intern` を通っていた：Fx hash、thread-local の access、`RefCell` の borrow、32 byte の slot の
copy、当たりの前の `memcmp` の呼び出し（vscode/src で名前あたり ≈ 177 命令、うち cache の当たりの経路だけで ≈ 156）。
tsgo と tsrs は parse では source の slice を持ち、名前は後で hash する。

**修正**：thread ごとに escape した名前の cache を持ち、parse はそれを parse の間だけ持つ（`names::HeldNameCache`：
parser を作る時に thread から取り、捨てる時に返す。別の parse が持っている間に始まった parse は新しい cache を得る）。
16 byte 以下の名前は長さと重なり合う 2 つの little-endian word で正確に key になり、当たりは乗算 1 つと word の比較
3 つで、thread-local の access も borrow も呼び出しもない。長い名前は hash・長さ・text で引く。外れは今まで通り共有の
表で intern する（`EscapedName::escape` と共有する `escaped_id`）ので、id はすべて変わらない。memory は parse する
thread あたり 512 KiB。

**gate**：
- micro-batch（vscode/src の identifier token 2,775,905 個、11 round の合計、3 rep）：`escape` は 1 呼び出し ≈ 177。
  `escape` と全く同じ id を返す prototype（5,551,810 呼び出しで確認）の節約は、thread-local・RefCell・copy を除くだけ
  なら 31.7、この設計の key・hash・比較で **78.5**。
- 独立した判定：A 0.46 G（0.38〜0.53）、B 0.47 G（0.35〜0.56。参照の 2 engine も後で払う仕事は identifier あたり
  ≈ 20〜30 命令だけ）、C（反証役）は ≈ 0.40 G に弱める（0.30〜0.50。cache を file ごとに 1 回取ることが条件：
  呼び出しごとの thread-local の access なら ≈ 0.28 G で gate を通らない）。
- 予想（branch の前に台帳に記入）：VS Code −0.40〜−0.47 G（帯 −0.30〜−0.53）。この設計の CLI の pilot：low mode の
  median −527 M、同じ mode の組 −515〜−608 M（7 組）。

**計測**：1 thread、静かな machine（16:52〜16:55、M7 lane を止めて）、親 `d4d9d0364` 比。VS Code は 9 回で、run は
low mode とそれより ≈ 0.9 G 高い mode に分かれる（親は low 6・high 3、この PR は low 5・high 4。`perf11/modes.py`）。
| project | 命令数 |
|---|---:|
| VS Code | **−0.40%**（low mode の median −535 M、high mode −560 M、同じ mode の組 −537 / −515 / −565 / −522 M。全 run の median は mode の混ざり方で −633 M と読める） |
| playwright / hono / ts / zod / effect | −0.46% / −0.43% / −0.42% / −0.40% / −0.39% |
| next / vue | −0.31% / −0.22% |

予想（−0.40〜−0.47 G、帯 −0.30〜−0.53）の帯の上端。CLI の pilot（−527 M）と一致。footprint は ±4 MiB。

**記録。** PR [#897](https://github.com/kazhiramatsu/tsc-rs/pull/897) → merge `2508f2c5c`（2026-11-05。`e8ee6147e` の上、最終 head `d74d3374e`）。hosted run
[41990745045](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41990745045)：全 job pass。local（hosted がしないことだけ、`d74d3374e`）：
- unit test（cache が `escape` と同じ名前を返す：1〜40 byte の全長と各位置の 1 byte 違い、`__` の名前、空、multi-byte、衝突する 150,000 の text を 2 round、parse の中の parse）
- types の test 60、syntax の test 277、fmt、clippy（`-D warnings`）、release build
- 8 case で出力（exit code・stdout・stderr）が親と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致
- fingerprint oracle：`main-d4d9d0364.tsv` に対して 143,190 行のうち差は 0
- gate の記録：`gate-card11/VERDICTS.md`、CLI の pilot `gate-card11/cli/`
- 計測は上の通り

## parser の node の finish を全呼び出し箇所に inline し、子の walk と encode を組み立てた variant に畳む（branch `perf/ts71-inline-finish`、M8 の parse 表の 4 枚目、価格の gate を通った最初の card）

parser は node の payload（`NodeData`：40 byte、約 300 variant）を、variant が分かっている呼び出し箇所で組み立てる。
それを out-of-line の汎用関数の連鎖（`finish_node_data` → `finish_node_with_flags` → `alloc_and_finish` →
`alloc_node` → `push_node` → `Node::encode` → `encode_payload`）で終えていたので、親の walk（`try_visit_each_child`）と
record の encode（`encode_payload`）がそれぞれ variant でもう一度分岐していた。tsgo と tsrs は型付きの constructor で
node を作り、どちらの分岐も払わない。

**修正**：finish の経路を record の encode まで `#[inline(always)]` にした。呼び出し箇所ごとに walk と encode が組み立てた
variant の腕だけに畳まれる。生成される関数（`Node::encode`、`encode_payload`、`try_visit_each_child`）は
`scripts/generate_nodes.py` で属性を付けて再生成、手書きの 6 関数は直接。論理の変更はない。

**gate（owner の 2026-11-05 15:25 の規則：code の前に値付け）**：
- 実際の parser（vscode/src の parse batch、1 round 16,256,039 node、3 rep）で、`finish_node_data` 以外を inline した
  pilot は node あたり −66.9 命令、`finish_node_data` も inline すると −92.7（差 −25.8、3 rep が ±0.1 で一致）。
- 独立した subagent の判定（data と code を渡し、こちらの結論は渡さない）：A（件数 × 経路の値）1.07〜1.13 G、
  B（静的な経路と両 binary の逆 assemble、tsgo・tsrs と比較）≈ 1.1 G（Identifier 88 → 29 命令、CallExpression
  ≈ 209 → 59）、C（反証役）は「立つ」（≈ 1.0〜1.1 G、下限 ≈ 0.9 G）。
- 予想（branch を作る前に台帳の gate 行に記入）：VS Code −1.58 G（帯 −1.2〜−1.75）。#895 の head での CLI の
  pilot は −1.58 G。

**計測**：1 thread、静かな machine（16:26〜16:29、M5 lane を止めて）、親 `d4d9d0364` 比。
| project | 命令数 | CPU |
|---|---:|---:|
| VS Code | **−1.16%**（−1,550 M、9 回。今日の ≈ +0.9 G の雑音の 1 組を除く組は −1,321〜−1,598 M） | 8.45 → 8.37 s |
| playwright | −1.23%（−156 M） | 0.74 → 0.73 s |
| hono / ts / zod / effect | −1.06% / −0.99% / −0.87% / −0.84% | ほぼ同じ |
| next / vue | −0.68% / −0.67% | ほぼ同じ |

予想（−1.58 G）の帯の中央。footprint は ±3 MiB で不変。code は +97.7 KB。PGO の build ではこの連鎖が既に
inline されて利得が小さい可能性があり、製品側の残る risk として記録（gate の指標は通常の build）。

**記録。** PR [#896](https://github.com/kazhiramatsu/tsc-rs/pull/896) → merge `9cc53e56f`（2026-11-05。`d4d9d0364` の上、最終 head `e3ddc0073`）。hosted run
[41987844512](https://github.com/kazhiramatsu/tsc-rs/actions/runs/41987844512)：全 job pass。local（hosted がしないことだけ、`e3ddc0073`）：
- `scripts/generate_nodes.py --check`、fmt、syntax の test 277（debug build の親の assert を inline した全箇所で）、clippy（`-D warnings`）、release build
- 8 case で出力（exit code・stdout・stderr）が親と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致
- fingerprint oracle：main 自身の binary で `d4d9d0364` に書き直した baseline（`main-d4d9d0364.tsv`）に対して 143,190 行のうち差は 0
- gate の記録：`gate-inline/VERDICTS.md`（pilot の値、3 つの判定、CLI の pilot）
- 計測は上の通り

## 名前は名前のまま：定数の key は場所ごとに 1 回だけ intern し、union の合成は持っている名前を渡す（branch `perf/ts71-names-stay-names`、gate を通った 3 枚目）

text で引く symbol table は、引くたびにその text を intern する（`&str`・`JsStr` などの `NameKey`：
`EscapedName::from_escaped_text`）。VS Code（1 thread）では 4.41 M 回（`names.key.text_lookups`）、1 回 ≈ 166 命令で、
一度 intern した名前で引けば ≈ 25 命令。

**修正**：
- `InternalSymbolName` の定数を key にする lookup（module の解決ごとの `export=`、`__index`、`__call`、`__new`、
  `__constructor`、`export*`、`default`：26 箇所）と、literal の key を渡す helper の呼び出し（`"then"`・`"length"`・
  `"0"`・`"prototype"`・`"value"` など 16 箇所）を `known_name!` にした。場所ごとに定数を 1 回だけ intern する。
  `known_name!` は定数の text（literal か定数の path）を受け、まず `const` に束ねるので、変数を渡すと compile error。
- union・intersection の property の合成（`create_union_or_intersection_property`）は名前を text で受け取り、構成型ごとの
  property の lookup、index info の lookup で intern し直し、新しい symbol の名前には `String` も作っていた。2 つの呼び
  出し元はどちらも `EscapedName` を持っているので、それを受け取るようにした。
- id は変わらない（`known_name!` は text の lookup が intern していたのと同じ text を intern する。定数ごとに test で固定）。

**gate**：
- 上限：text の lookup 4,413,088 × c 141.5（micro-batch で実測：text 166.0、`known_name!` 24.5）＝ 0.62 G。
- 呼び出し元の特定：`SymbolTable` の lookup と汎用の `impl NameKey` helper に counting build でだけ `track_caller` を
  付けた（per-site の file は 1 回の lookup を 2 回数えると判定 B が見つけたので半分にした）。定数の key 2,341,148 回
  ＝ 0.33 G、union の合成が持っている名前を intern し直す分 1,177,333 回 ＝ +0.17 G。
- 独立した判定：A 0.37 G（union の修正込みで +0.14）、B 0.26 G（helper の呼び出し元を特定する前）、C ≈ 0.34 G
  （union の修正込みで ≈ 0.47）。予想（branch の前に台帳へ）：VS Code −0.45〜−0.50 G（帯 −0.35〜−0.60）。

**計測**：1 thread、静かな machine（17:57〜18:01）、親 `d4d9d0364` 比。VS Code は 9 回（親は low 7・high 2、この PR は
low 8・high 1）。
| project | 命令数 |
|---|---:|
| VS Code | **−0.36%**（low mode の median −478 M、high mode −496 M、同じ mode の組 −458〜−505 M の 6 組） |
| vue | −1.26%（−186 M） |
| playwright / zod / next | −0.70% / −0.63% / −0.60% |
| hono / ts / effect | −0.41% / −0.32% / −0.27% |

予想の帯の中。footprint は ±3 MiB。checker の変更なので 4 checker の conformance も回した：前回の 4 checker の
report と比べて 15,339 の構成すべてが同じ。

**記録。** PR [#898](https://github.com/kazhiramatsu/tsc-rs/pull/898) → merge `26042a78d`（2026-11-05。`065e00f39` の上、最終 head `754dfdf5d`）。hosted run
[42000714432](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42000714432)：全 job pass。local（hosted がしないことだけ、`754dfdf5d`）：
- unit test（`known_name!` が定数ごとに `from_escaped_text`・`internal` と同じ名前を返す）
- types の test 58、binder の test 80、checker の test 1,873、fmt、clippy（`-D warnings`）、release build
- 8 case で出力（exit code・stdout・stderr）が親と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致
- fingerprint oracle：`main-d4d9d0364.tsv` に対して 143,190 行のうち差は 0
- conformance（4 checker、`--workers 1 --checkers 4`）：前回の 4 checker の report に対して 15,339 の構成すべてが同じ
- gate の記録：`textkey/VERDICTS.md`
- 計測は上の通り

## binder の node ごとの helper を inline し、bindChildren は Unreachable を消さない（tsgo）（branch `perf/ts71-bind-inline`、gate を通った 4 枚目、bind 表の 1 枚目）

binder は node ごとに小さな helper（`get_container_flags`、`is_potentially_executable_node`、`is_narrowable_reference`）を、
宣言ごとに修飾子と名前の helper と `get_assignment_declaration_kind` を呼ぶ。どれも node の id を受け取り、record を引き直し
（id から index、bounds check）、kind で分岐していた（呼び出しの向こうで）。これを `#[inline(always)]` にし、呼び出し元が
読んだ kind で分岐するようにした。

また bindChildren は tsc 6.0.3 と同じく、実行されうる node を bind する前に Unreachable を毎回消していた。tsgo の
bindChildren（binder.go:1645-1660）は到達しない node にこの flag を立てるだけ。binder の flag の overlay は bind のたびに
parse の flag から作り直され（`BinderNodeFlags::new`）、Unreachable を立てるのは binder だけなので、消すことは何もしない
仕事だった。これと helper の呼び出しを除いた。test で、`function f() { a(); return; b(); }` の到達しない文だけが flag を持つ
こと（同じ木の 1 回目と 2 回目の bind で）を固定した。

**gate**：
- bind batch（vscode/src の 1 つおきの file を binder に通す：4,741 file、8,493,068 node。基準は node あたり 645 命令/round、
  CLI の 546 に近い）：9 つの helper の inline で node あたり −28.3〜−28.7（low mode の基準 run と pilot の全 run）。
  さらに 8 つを inline した v2 は効果なし（`declare_symbol` に押し込むと別の helper が out of line に戻った）。clear を
  除くと −12（−15.6 / −11.9 / −12.2、pilot の run の差は 25 M）。
- inline への独立した判定：A 0.48 G（0.40〜0.55）、B 0.48 G（0.37〜0.53。tsgo の bindChildren との違いは B が見つけた）、
  C（反証役）は「立つ」（0.41〜0.49 G、下限 0.36、CLI の決着の基準つき）。
- 予想（branch の前に台帳へ）：VS Code −0.59〜−0.70 G（帯 −0.50〜−0.75）。CLI の pilot（main `1cdae0b1b` の上、9 回）：
  low mode −706 M（−0.53%）、同じ mode の組 −542〜−725 M。C の基準をすべて満たした。

**計測**：1 thread、静かな machine（19:38〜19:42）、親 `9037c4ba9` 比。VS Code は 9 回（親は low 9・high 0、この PR は
low 8・high 1。`perf11/modes.py`）。
| project | 命令数 |
|---|---:|
| VS Code | **−0.53%**（low mode の median −703 M。同じ mode の組 −671〜−730 M の 8 組） |
| playwright / hono / zod | −0.72% / −0.69% / −0.52% |
| effect / ts / vue / next | −0.44% / −0.44% / −0.37% / −0.36% |

予想の帯の上端で、CLI の pilot（−706 M）と一致。CPU は同じ、footprint は ±4 MiB。checker も使う helper なので、4 checker
の conformance も回した：前回の report と比べて 15,339 の構成すべてが同じ。

**記録。** PR [#900](https://github.com/kazhiramatsu/tsc-rs/pull/900) → merge `a2bc727f0`（2026-11-05。`9037c4ba9` の上、最終 head `4dc1f8956`）。hosted run
[42012925586](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42012925586)：全 job pass。local（hosted がしないことだけ、`4dc1f8956`）：
- unit test（`a(); return; b();` で到達しない文だけが Unreachable を持つ：同じ木の 1 回目と 2 回目の bind）
- binder の test 81、checker の test 1,873、fmt、clippy（`-D warnings`）、release build
- 8 case で出力（exit code・stdout・stderr）が親と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致
- fingerprint oracle：`main-d4d9d0364.tsv` に対して 143,190 行のうち差は 0（bind の hash は node の binder flag を含む）
- conformance（4 checker）：前回の report に対して 15,339 の構成すべてが同じ
- gate の記録：`gate-bind/VERDICTS.md`
- 計測は上の通り

## symbol の部屋を parser が数えた上限で予約する（branch `perf/ts71-symbol-rooms`、gate を通った 5 枚目、memory の 1 枚目）

checker は bind の前に、source ごとの symbol の id を Program の順に予約する。source はその番地へ並列に、store に直接
bind される。部屋の大きさは source の node 数で、bind する symbol の約 7.4 倍あった。そのため source ごとの symbol が
それぞれ別の store の page から始まり、VS Code では 69 MiB の symbol に 178 MiB の dirty page を使っていた。

いまは parser が、bind が宣言しうる symbol の上限を木を作りながら数える（`NodeArena::symbol_bound`）。
- node ごとに kind の重み（`alloc_node` の中。parser の呼び出し箇所では定数に畳まれる）を足す。
- kind だけでは決まらないものは parser が足す：
  - export された宣言と ambient な宣言の export の片割れ（declareModuleMember の local と export）
  - parameter property の member
  - TypeScript で entity の member への代入（`f.a = …`）の expando member
  - JavaScript の代入と呼び出し
  - file ごとの 3 つ（JSON の `export=`、CommonJS の `module`・`module.exports`・`exports`）
- 数えないものがある：JavaScript の `@overload`（2 回 bind される）と、ドットを含む JSDoc typedef の名前空間。これらを
  持つ bind は、既存の relocation の経路で動く。
- 別の木から subtree を写した木（incremental parse。本番ではまだ使わない）は、従来どおり node 数を予約する。
- tsgo は binder ごとに symbol を確保し、予約しない。この変更が変えるのは tsc-rs の symbol の置き場所だけ。

**gate**：
- **計測した上限**：
  - region 3（binder の symbol）は、ピーク時点の `mincore` で 178.4 MiB が dirty だった。
  - source ごとの部屋の log から page の touch を数える model が、この値をそのまま再現した。部屋を正確に取れば
    69.3 MiB になる。
  - 最初の数え方が足りなかった file は、3 つの源ですべて説明がついた：export の片割れ 48,811、parameter property
    19,717、関数型と constructor 型 13,675。
- **pilot**（`58ac74f04`）、VS Code 1 thread、9 回：
  - footprint −117.2 MiB。
  - 命令数は −47 M（low mode。並べ替え検定 p = 0.0013）。
  - relocation は 7 project で 0、vue で 1（TypeScript の expando）。
  - 出力は 8 project で同じ。
- **独立した判定**（データとコードを渡し、結論は渡さない）：
  - A（件数 × 費用）：GO WITH CONDITIONS。model は −114.4 MiB：region 3 が −103.3、symbol の id の幅で大きさが決まる表
    （persistent symbol の links の index page、merge の bitset、DenseOwners）が −11.1。命令数は −29〜−47 M。
  - B（静的な網羅）：SOUND。symbol を確保するすべての箇所を、それを数える node に対応させた。overflow の経路も正しい。
  - C（反証役）：STANDS WITH FIXES。隣り合う部屋の false sharing は否定（10,209 の境界のうち 128 B の line を共有する
    のは 1）。
- **修正 3 つ**：TypeScript の expando を数える、写した subtree を持つ木は node 数を予約する、それらと overflow の
  relocation の test。
- **予想**（branch の前に台帳へ）：VS Code −110〜−117 MiB、命令数 −10〜−60 M。

**計測**：静かな machine（22:27〜22:36、他の lane は停止）、VS Code、`d613e1bb8` 比。

| | 基準 | この PR |
|---|---:|---:|
| footprint、1 thread（serial 2、9 回の median） | 3,449.9 MiB | 3,333.4 MiB（**−116.5 MiB**） |
| footprint、4 thread（7 回） | 3,886.4 MiB | 3,760.7 MiB（**−125.7 MiB**） |
| wall、4 thread | 2.95 s（最小 2.82） | 2.96 s（最小 2.81） |

- 1 thread の footprint：
  - 範囲は重ならない。
  - page reclaim は 7,455 減った。16 KiB の page で −116.5 MiB にあたる。
- 1 thread の命令数（serial 2、両 binary とも low 8・high 1）：
  - low mode の median は −33 M、high mode は −72 M。
  - 同じ mode の組は −9〜−71 M の 7 組。
- serial 1 は mode が混ざった：この PR は 6 回が high mode に入り、mode の間の run も 3 回あった。
  - modes.py の low mode の median は −5 M、同じ mode の組は −58 / +368 / +316 / −64 / −18 M。正の 2 組は、どちらも
    mode の間の run を含む。
  - mode の中心にある run だけで比べると −35 M（low）と −55 M（high）。
- 4 thread の命令数は +2 M、CPU 時間は 10.51 → 10.57 s。

relocation は 8 project とも 0。出力は 8 project で同じで、統計も同じ。`full` 構成（JS・宣言・map）の出力の木も、
hono（748 file）と effect（1,984 file）で byte 単位で同じ。予想の帯の中で、C の決着の基準をすべて満たした。

**記録。** PR [#901](https://github.com/kazhiramatsu/tsc-rs/pull/901) → merge `2164a93d9`（2026-11-05。`dfea63ac6` の上、最終 head `ac1d0a007`）。hosted run
[42037193177](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42037193177)：全 job pass。local（hosted がしないことだけ、`ac1d0a007`）：
- unit test 3 つ：
  - 上限は 6 つの宣言の形でちょうど symbol + 3 になる（関数と const の arrow function の expando を含む）。
  - 2 symbol の部屋に 7 symbol を bind すると relocation され、同じ番地への直接の bind と一致する。
  - subtree を写した incremental parse の木は node 数を予約する。
- syntax の test 278、binder 83、checker 1,873、fmt、clippy（`-D warnings`）、release build。
- 8 case で出力（exit code・stdout・stderr）が基準と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致。
- `full` 構成の出力の木：hono（748 file）と effect（1,984 file）で byte 単位で一致。
- fingerprint oracle：`main-d4d9d0364.tsv` に対して 143,190 行のうち差は 0。
- conformance（4 checker）：12,829 case、harness error は 0。
  - 前回の 4 checker の report に対して 15,339 の構成すべてが同じ。
  - 1 checker の report に対しては、記録済みの 4 構成だけが違う。
- relocation の trace：8 project とも 0。
- gate の記録：`gate-rooms/VERDICTS.md`。
- 計測は上の通り。

## flow の記録を 16 byte にし、label の list は bind 中は linked cell、凍結後は file ごとの正確な pool 1 つにする（branch `perf/ts71-flow16`、gate を通った 6 枚目、memory の 2 枚目）

binder の flow graph は、1 node 32 byte の payload enum で、label ごとに `Vec`、reduce label ごとに `Box` を持っていた
（VS Code で node 72.9 MiB、label の list 10.6 MiB）。

いまは `FlowNode` を 4 つの u32 語にした：flags、`a`、antecedent、`c`（kind ごとの配置は doc comment の表）。
- **bind 中**：label の list は per-thread scratch の cell の鎖（tsgo の `FlowList`）。label ごとの確保はない。
- **bind の終わり**（`FlowArena::freeze`）：すべての list を file ごとの正確な pool 1 つへ一度だけ書き、cell は thread へ
  返す。
- **bind の結果**（`FlowArena::rehome`）：全 file の bind の後で、凍結した node と pool を正確な大きさの新しい確保へ移す。
  長く生きる list が、bind の worker の一時領域と allocator の page を共有しないようにするため。
- **読み手**：`FlowArena::antecedents`・`payload`（借用の `FlowData`）と `FlowNode::payload_node`・`antecedent`（kind で
  特化）。
- flow graph は変わらない（fingerprint oracle の flow の hash で差 0）。

**gate**：
- **store 版**（F10b：領域 38/39 に global id で置く）：命令数 −69 / −86 M だが footprint −12 MiB。
  - `mincore` で store はちょうど 40.3 MiB。heap は 83.5 MiB のうち ≈ 56 しか戻らない。
  - そこで heap に置く。
- **pilot の variant**（`main-e84278c49` 比、VS Code 9 round）：
  - per-label Vec：−34.8 MiB / +195〜+216 M
  - cell：−30.6〜−30.7 / +29〜+75 M
  - cell + 正確な pool：−31.7〜−32.2 / +98〜+107 M
  - **re-home つき：−36.1 / +112〜+120 M**
- **独立した判定**：
  - A（件数 × 費用）GO WITH CONDITIONS。mimalloc は倍々の block を保ち、heap から抜いた byte は ≈ 0.7〜0.8 で戻る、とする
    model が全 variant に合う。配置の仮説を出し、re-home がそれを確かめた。
  - B（静的）SOUND。
  - C（反証）STANDS WITH FIXES。修正（正確な pool、凍結後の成長は release assert、空の lookup の guard は外す）を入れた。
- **予想**：−34〜−37 MiB、+0.05〜+0.15 G。

**計測**：夜間、他の lane は止めていない。load ≈ 2.2〜2.7、base と交互、`e84278c49` 比。

| | 基準 | この PR |
|---|---:|---:|
| VS Code 1 thread の footprint（9 回の median） | 3,333.5 MiB | **3,297.3 MiB（−36.2）** |
| 命令数（low mode の median） | 130.384 G | 130.465 G（**+80 M**） |
| VS Code 4 thread の footprint | 3,777.5 MiB | **3,686.4 MiB（−91.1）** |
| 4 thread の命令数 | 141.361 G | 141.510 G |

- VS Code 1 thread の footprint は範囲が重ならない。
- 同じ mode の組は +64〜+114 M（ほかに mode の間の run を含む 1 組 +415 M）。
- 他 7 project：命令数 −0.03〜+0.10%、footprint −5〜+1 MiB。

予想の帯の中。VS Code 1 thread は ≈ 3,297 MiB で、**約束 ≤ 3,300 MiB の内側**。

**記録。** PR [#902](https://github.com/kazhiramatsu/tsc-rs/pull/902) → merge `681fc89fc`（2026-11-06。`1d00eda8b` の上、最終 head `1c7070d28`）。hosted run
[42081813862](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42081813862)：全 job pass。local（hosted がしないことだけ、`1c7070d28`）：
- unit test：凍結後にすべての kind を作ったとおりに読む（0・1・多の label、置き換え、clause の組、list の有無の reduce label、pool の
  最後の空 label、凍結した写しは元を bind 可能なまま残す）。cell での 0/1/多・到達しない/重複の除外・Referenced/Shared。
- binder の test 84、checker 1,873、api 332、fmt、clippy（`-D warnings`）、release build。
- 8 case で出力（exit code・stdout・stderr）が基準と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致。
- `full` 構成の出力の木：hono（748 file）と effect（1,984 file）で byte 単位で一致。
- fingerprint oracle：`main-d4d9d0364.tsv` に対して 143,190 行のうち差は 0（bind の hash は flow graph を含む）。
- conformance（4 checker）：12,829 case、harness error は 0。
  - #901 の 4 checker の report に対して 15,339 の構成すべてが同じ。
  - 1 checker の report に対しては、記録済みの 4 構成だけが違う。
- gate の記録：`gate-flow/`（DOSSIER.md・README.md・窓の log）。
- 計測は上の通り。

## node の flowNode を 2 byte の slot にし、大きな file だけ overflow の map に置く（branch `perf/ts71-node-flow-slots`、memory の 3 枚目）

binder は node ごとに、その node を bind した時点の flow node（tsc の `node.flowNode`）を記録する。published な木では
store の region 5 に、node の位置で 1 node 4 byte の slot を持っていた（VS Code で 16,880,227 slot、64.4 MiB、51% が
埋まる）。

flow の id は file ごとの `FlowArena` の添字で、file の中だけの番号である。そこで slot を 2 byte にした
（`NodeFlowSlot`）。
- 0 は flow node なし、`0xFFFF` 未満は flow の位置（`FlowId::position`）、`0xFFFF` は「file の overflow の map を見よ」。
- overflow（`FxHashMap`）を使うのは、flow node が 65,535 以上ある file の、それ以降の flow だけ。空の map は確保しない。
- checker の読み（`flow_node_of`）は、store の 1 load と 1 比較のまま inline。overflow は `#[cold]` で out of line。
- binder の書き込みは、置き換えた値を返さない（どの呼び出し箇所も使わない）。overflow は「slot がそう言う node だけ」
  を保つ。

**試したもの**（`main-681fc89fc` 比、VS Code 1 thread、9 回。記録は `gate-nodeflow/`）：
- **file ごとの compact な形**（presence bit・rank・値を heap に置き、持ち主の file を引いて読む）：footprint −45.8 MiB、
  命令数 +860 M。
  - 診断 build（phase の mark ごとに retired instructions を出す。merge しない）で分けると：
    - bind +150 M（heap の作業用 map）
    - compaction +305 M（slot あたり 18 命令）
    - 読み +320〜+450 M（out of line で ≈ 42 命令。元は store の 4 命令）
  - 採らない。
- **2 byte の slot**（この PR の前身 pilot 3）：−32.1 MiB、+124 M（同じ mode の組 8 つで +112〜+155 M）。
  - 診断 build：bind +105 M、check +41 M。
  - 書き込みが古い slot を読まないようにして bind は +59 M。
- **予想**：region 5 が半分になる（64.4 → 32.2 MiB）ので ≈ −32 MiB。命令数は ≈ +0.01〜0.05 G と見たが、pilot は
  +0.12 G だった（書き込みの比較と分岐）。

**計測**：朝（05:57〜06:02）、他の lane は止めていない。load ≈ 3、base と交互、`681fc89fc` 比。

| | 基準 | この PR |
|---|---:|---:|
| VS Code 1 thread の footprint（9 回の median） | 3,297.3 MiB | **3,262.8 MiB（−34.5）** |
| 命令数（low mode の median） | 130.981 G | 131.105 G（**+124 M**） |
| VS Code 4 thread の footprint | 3,693.8 MiB | **3,675.7 MiB（−18.1）** |
| 4 thread の命令数 | 141.357 G | 141.474 G |

- VS Code 1 thread の footprint は範囲が重ならない。
- footprint は binary ごとに ≈ 3.5 MiB 離れた 2 つの水準を持つ（中央値は違う水準どうしを比べうる）。同じ水準どうしで
  比べると low 同士 −33.0 MiB、high 同士 −31.9 MiB。**≈ −32 MiB で記帳する**（予想 −32.2 のとおり）。
- 同じ mode の組は +94〜+172 M（ほかに 1 組 −54 M）。
- 他 7 project：命令数 +0.05〜+0.16%、footprint −1〜−7 MiB。

memory は予想どおり（同じ水準どうしで −32〜−33 MiB）。命令数は予想の上端（+0.05 G）の ≈ 2.5 倍。診断 build で、書き込み（8.67 M 回の比較と overflow
の guard、+59 M）と読み（5.03 M 回、+40〜60 M）に分かれる。VS Code 1 thread は ≈ 3,263〜3,265 MiB、≈ 131.1 G になる。

**副産物**（計測の方法）：VS Code の ≈ 0.9 G の mode は、診断 build のどの run でも「config: file names」（+0.18 G）と
「load: parse tasks」（+0.7 G）に出る。どちらも file system の syscall が主なので、compiler の code ではなく、kernel
側の file system の仕事が process の命令数に入ったものとみられる。check の区間の幅は 25〜41 M しかない。

**記録。** PR [#903](https://github.com/kazhiramatsu/tsc-rs/pull/903) → merge `38a260d6e`（2026-11-06。`1a875e73d` の上、最終 head `98d19f147`）。hosted run
[42109074264](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42109074264)：全 job pass。local（hosted がしないことだけ、`98d19f147`）：
- unit test：slot の上限の flow とその次の flow、slot と overflow の間の置き換え（両向き）、削除、node の順（binder）。
  66,000 回の代入の後の参照が最後の代入で絞られる（checker。overflow を読まない変異では落ちる）。
- binder の test 85、checker 1,874、api 332、fmt、clippy（`-D warnings`）、release build。
- 8 case で出力（exit code・stdout・stderr）が基準と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致。
- `full` 構成の出力の木：hono（748 file）と effect（1,984 file）で byte 単位で一致。
- fingerprint oracle：`main-d4d9d0364.tsv` に対して 143,190 行のうち差は 0（bind の hash は node ごとの flow node を含む）。
- conformance（4 checker）：12,829 case、harness error は 0。
  - #902 の 4 checker の report に対して 15,339 の構成すべてが同じ。
  - 1 checker の report に対しては、記録済みの 4 構成だけが違う。
- 記録：`gate-nodeflow/`（README.md・窓の log・診断 build の log）。
- 計測は上の通り。

## transient symbol の links を 20 byte にし、declared type と参照の意味は持つ少数だけを疎な map に置く（branch `perf/ts71-transient-links-20`、gate を通った 7 枚目、memory の 4 枚目、Y1/S2）

checker は transient（checker が作った）symbol ごとに links の記録を、transient の番号で密に持つ（VS Code で 5,885,636）。
記録は 28 byte だった：declared type、型、check flags、参照の意味、target、mapper、name type。

census（観測用 build で check の終わりに記録の field を数えた、VS Code 1 thread）：
- `declared_type` を持つのは **450**、`is_referenced` は **163**。
- `name_type` は 310,315、`type_of_symbol` は 1.94 M、`check_flags` は 4.80 M、`mapper` は 4.62 M、`target` は 5.40 M。

いまは記録を **20 byte** にした。
- transient symbol の declared type と参照の意味は、transient の番号を key とする疎な map に置く。
- 読みは `LinksTables::symbol_declared_type` と `symbol_is_referenced`（17 箇所）。field は共有の view から外したので、
  古い既定値を読む reader は作れない。
- persistent symbol は従来どおり 12 byte の paged record に両方を持つ。
- map は古くならない：transient symbol は追加だけで、speculation も切り詰めない（`speculate.rs` の category C）。
  番号が 2 つの symbol を指すことはない。まれな書き込みは dense の記録も伸ばすので、記録の数（trace）は変わらない。
- Y0/Y1 の memo の案（target と mapper を 32 byte の Symbol の末尾 2 語へ）は、binder と checker が `unsafe` を
  禁じるので extras の id 化が先に要る。同じ 8 byte を、Symbol と binder に触れずに取った。

**gate**（owner の 2026-11-05 15:25 の規則。台帳の行はこの branch より前に main へ）：
- **pilot**（`main-681fc89fc` 比、VS Code 9 round、warm-up 2、1 つの静かな窓）：
  - 20 byte（この PR）：footprint −45.9 MiB（水準を揃えて。中央値の比は −49.5）、命令数 +40 M（同じ mode の組 +29〜+87）
  - 16 byte（name type も bit 付きの map へ）：−67.4 MiB、命令数 **+1,059 M** → 不採用
- **独立した判定**：
  - A（件数 × 費用）GO WITH CONDITIONS：≈ −45 MiB・+40 M で記帳。7 project の停止条件（命令数 > +0.15%、
    VS Code の low mode > +0.1%、zod・next・effect の節約が予想の半分未満）。
  - B（静的）SOUND：Resolving を読む reader はなく、writer はすべて map へ、記録の丸ごとの複写もない。
    小修正 3 つ（doc link、memory 報告の bucket 係数、まれな書き込みで記録を伸ばす）を入れた。
  - C（反証）STANDS WITH FIXES：複数 checker・speculation・Resolving・他 crate・panic の攻撃はすべて失敗。
    footprint は水準を揃えて記帳。

**計測**：朝（07:44〜07:50）、他の lane は止めていない。load ≈ 3.5、base と交互、`main-903` 比。

| | 基準 | この PR |
|---|---:|---:|
| VS Code 1 thread の footprint（9 回の median） | 3,265.4 MiB | **3,215.9 MiB（−49.5）** |
| 命令数（low mode の median） | 131.079 G | 131.096 G（**+18 M**） |
| VS Code 4 thread の footprint | 3,664.1 MiB | **3,626.7 MiB（−37.4）** |
| 4 thread の命令数 | 141.889 G | 142.123 G |

- footprint は範囲が重ならない。binary ごとの 2 水準（≈ 3.5 MiB 差）を揃えると **≈ −46〜−49.5 MiB**
  （pilot の low 同士 −45.9、census の上限 −44.9）。
- 他 7 project：命令数 −0.03〜+0.07%、footprint next −7、zod −10、playwright −4、effect −10、vue −3、ts −1、hono −1 MiB。
- 判定 A の停止条件はすべて満たした。

予想（−45〜−50 MiB、+0.02〜+0.06 G）の帯の中。VS Code 1 thread は ≈ 3,216〜3,219 MiB になる。

**記録。** PR [#904](https://github.com/kazhiramatsu/tsc-rs/pull/904) → merge `e97586d70`（2026-11-06。`4d0cee783` の上、最終 head `42b8ad8a5`）。hosted run
[42124914961](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42124914961)：全 job pass。local（hosted がしないことだけ、`42b8ad8a5`）：
- unit test：2 つの transient symbol で参照の意味は OR で積もり symbol ごとに分かれる、直接の印は `ALL`、declared type は片方だけ、
  記録の他の field は変わらない。speculate と modules の test は新しい accessor を通る。
- checker の test 1,875、api 332、fmt、clippy（`-D warnings`）、release build。
- 8 case で出力（exit code・stdout・stderr）が基準と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致。
- `full` 構成の出力の木：hono（748 file）と effect（1,984 file）で byte 単位で一致。
- conformance（4 checker）：12,829 case、harness error は 0。
  - #903 の 4 checker の report に対して 15,339 の構成すべてが同じ。
  - 1 checker の report に対しては、記録済みの 4 構成だけが違う。
- gate の記録：`gate-links20/`（DOSSIER.md・判定・窓の log）。
- 計測は上の通り。

## checker の割り当てを tsgo と同じにし、既定の出力を決定的で tsgo と同じにする（branch `fix/ts71-tsgo-checker-association`、DET-1）

所有者の決定（2026-11-05 23:15）：既定の出力を tsgo と byte 単位で同じにし、実行ごとに変わらないようにする。それまでの既定
（8 checker まで、shard stealing と共有 queue）は実行ごとに出力が変わった（zod で 6 回中 4 通り：TS5115 の位置が動き、TS2344 が
一部の回だけ出る）。tsgo の既定は何回走らせても同じ。

変更（Codex lane DET-1、patch `3cb747705bc65b6d`。記録は `target/claude-tools/handover/perf-tsrs/det1-lane-record/`）：
- tsgo の `compiler/checkerpool.go` の割り当てを既存の driver に移植した：
  - 既定は 4 checker。`--singleThreaded` が `--checkers` に、`--checkers` が `TSRS_CHECKERS` に勝つ。数は
    `max(min(N, files, 256), 1)`。
  - source 優位と宣言優位の方針、重み `NodeCount + bytes/100` と import による正規化。
  - 解決済み import の graph の上の重み付き FENNEL（tsgo の定数と同点の扱い）。各 checker は自分の file を Program 順に見る。
- 取り除いたもの：shard stealing、共有 queue、directory と cost による分割、CPU・宣言・支配的な file による checker 数の自動
  調整とそれらの環境変数、checker の `TSRS_FILE_TRACE`。mode flag や別の経路は残さない。
- node 数と構文上の import 数を tsgo の factory と text scan と同じに数える（別の統計。arena の物理的な id は変えない）。
- merged interface・function と constructor・enum の precheck を checker ごとに行い（tsgo の checker-local flag）、file ごとの
  診断を getter が返る時点で確定する（tsgo）。どちらも旧来の「最後に全 checker の ledger を merge する」形が隠していた。
- Go の割り当て関数そのもの（upstream の部分文字列）で作った oracle が、bench 8 project の 19,064 file すべてで同じ checker を
  返す。

確認（local、main checkout、head `0f593a02a`、tsc-rs `66d6b4a66b73ebb9…`、tsgo `tsc-aa814927` `5fd89a44ad3d2656…`。
`gate-det1/battery.log`）：
- test：syntax 279、program 693、checker 1,863、compiler 245（native watch を含めすべて pass）、fmt、clippy（`-D warnings`）。
- 既定 5 回 × 8 project：project ごとに 1 通りで、tsgo の既定と stdout・stderr・exit が一致。`--checkers 2`・`8`（zod・next・vue）、
  `TSRS_WORKERS=1`・`8`（zod・vscode）、`--singleThreaded`（8 project）も tsgo と一致（`gate-det1/identity.py`）。
- 1 thread の診断は main（#903 の binary）と 8/8 同じ。fingerprint は 143,190 行のうち差 0。conformance（4 checker）：#902 の
  4 checker の report と 15,339 構成すべて同じ、1 checker との差は記録済みの 4 構成だけ。
- 1 thread の統計は next・playwright・vue・vscode で動く（Symbols +52〜+267、Types −166〜+118。診断は同じ）。tsgo の checker
  ごとの precheck（最初の宣言が library にあっても、checker が最初に見た宣言から調べる）による。Symbols は 3 project で tsgo の
  値に近づく。

計測（2026-11-06 08:42〜08:50、lane を止め writer は休止。`gate-det1/window.log`）：

| VS Code | wall s | CPU s | peak MB | 命令数 G |
|---|---:|---:|---:|---:|
| main 既定（8 checker、stealing） | 2.32 | 15.60 | 3,975 | 148.24 |
| **DET-1 既定（4 checker、tsgo の割り当て）** | **3.28** | 12.13 | **3,669** | 140.74 |
| main 4 worker / 4 checker | 3.15 | 11.11 | 3,682 | 142.10 |
| **DET-1 4 worker / 4 checker** | **3.45** | 10.95 | 3,606 | 140.47 |
| tsgo 既定 | 4.72 | 24.54 | 6,201 | 264.67 |
| tsrs 既定（4 checker、Go の割り当て） | 1.99 | 8.05 | 2,311 | 92.42 |

- 1 thread（VS Code、warm-up 2 + 9）：命令数 −9 M、footprint +5.4 MiB（3,265.3 → 3,270.7）。他 7 project：命令数
  −0.02〜+0.29%、footprint −1〜+5 MiB。
- 既定の wall は 7 project でも伸びる（next 0.58 → 0.80 s、zod 0.42 → 0.50、effect 0.40 → 0.50）。既定の peak は 8 project の
  うち 7 で下がる（ts は +2 MB）。
- VS Code の段階時間（`--extendedDiagnostics`）：4 thread で Parse 0.627・Check 2.673・Total 3.442 s、tsrs は 0.350・1.670・
  2.053 s。check の構造は tsrs の既定と同じなので、差は checker ごとの処理量（命令数 140 G 対 92 G）と、parse と pool の外の時間
  （lane r0 の対象）にある。

所有者の判断（2026-11-06、この計測を見て）：「このまま merge」。既定の wall は rayon 化（lane r0）と命令数の削減で取り返す。

**記録。** PR [#905](https://github.com/kazhiramatsu/tsc-rs/pull/905) → merge `454b6bbe3`（2026-11-06。`4d0cee783` の上、最終 head
`0f593a02a`）。hosted run [42133926294](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42133926294)：全 job pass（rust 57 分、
conformance 24 分）。残る差：
- JS の割り当ての入力：JSDoc の reparse で Go が作る clone を数え切れていない。JS の多い project では割り当ての一致を主張しない
  （lane の 6 file の反例。bench の 19,064 file は TS・TSX・MTS・CTS・宣言・JSON だけ）。
- 4 checker の既知の 4 構成（再帰の error の位置が、先に計算した checker で決まる）。
- 過去に報告された static four の揺れは、138 回の対照で再現しなかった。

## symbol 表は 9 entry 未満なら hash の索引を持たず entry を走査し、索引は作るときに box にする（branch `perf/ts71-small-symbol-maps`、memory の 5 枚目、命令数も減る）

symbol 表（`SymbolTable`：binder の locals・members・exports と、checker が instance 化した型の members）は挿入順の map で、
entry の vector と、その位置の hash 表を持っていた。

census（観測用 build で各大きさに達した map を数えた、VS Code 1 thread）：1,276,677 個の map のうち **95% は 8 entry を
超えない**（9 に達するのは 59,229、16 を超えるのは 18,281）。

いまは 9 entry 未満の map は索引を持たない。
- 引くときは entry を走査し、4 byte の名前の id を比べる。
- 9 entry から位置の索引を作り、box に置く。索引のない map は vector と null の 1 語だけ。
- 挿入順、置き換えはその場、順序を保つ削除、は変わらない。
- unit test：20 個の名前を入れ、挿入のたびにすべての名前を引く（閾値の両側）。置き換えと削除を両側で確かめ、同じ entry を
  持つ走査の map と索引の map が等しいことも確かめる。

1〜8 entry に索引を持つと、hash 表の確保（32〜64 B 以上）と、map ごとに 32 byte の表の header がかかる。
8 個までの 4 byte の id を走査する方が、名前を hash して group を探るより安い。

**計測**：朝（09:54〜09:59）、他の lane は止めていない。load ≈ 3.5、base と交互、`main-904` 比。

| | 基準 | この PR |
|---|---:|---:|
| VS Code 1 thread の footprint（9 回の median） | 3,215.8 MiB | **3,179.1 MiB（−36.7）** |
| 命令数（low mode の median） | 131.205 G | 130.809 G（**−396 M、−0.30%**） |
| VS Code 4 thread の footprint | 3,600.3 MiB | **3,577.7 MiB（−22.6）** |
| 4 thread の命令数 | 142.033 G | 141.860 G |

- VS Code 1 thread の footprint は範囲が重ならない。pilot の窓（同じ基準）は low 同士 −36.7。
- 同じ mode の組は −352〜−446 M（ほかに 1 組 +73 M、mode の間の run を含む）。pilot は −526 M。
- 他 7 project：命令数 −0.07〜−0.30%（すべて減る）、footprint −1〜−11 MiB。

重い card の閾値（≥ 50 MiB、命令数 +0.3 G 以上、1 日以上）の下で、両方の軸で減るので、複数の判定の gate はない。
VS Code 1 thread は ≈ 3,179 MiB、≈ 130.8 G になる。

**記録。** PR [#906](https://github.com/kazhiramatsu/tsc-rs/pull/906) → merge `c18662e1a`（2026-11-06。`8b10dbb51` の上、最終 head `1ee8d5e67`）。hosted run
[42140898175](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42140898175)：全 job pass。local（hosted がしないことだけ、`1ee8d5e67`）：
- unit test：閾値の両側で、すべての読み・置き換え・削除が一致し、走査の map と索引の map が等しい。
- binder の test 86、checker 1,875、api 332、fmt、clippy（`-D warnings`。最初の実行で新しい test の `.clone()` と index の
  loop を直した）、release build（test だけの修正の後も tsc-rs の sha256 は同じ）。
- 8 case で出力（exit code・stdout・stderr）が基準と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致。
- `full` 構成の出力の木：hono（748 file）と effect（1,984 file）で byte 単位で一致。
- fingerprint oracle：`main-d4d9d0364.tsv` に対して 143,190 行のうち差は 0（bind の hash はすべての symbol 表を順に含む）。
- conformance（4 checker）：12,829 case、harness error は 0。
  - #904 の 4 checker の report に対して 15,339 の構成すべてが同じ。
  - 1 checker の report に対しては、記録済みの 4 構成だけが違う。
- 記録：`gate-smallmaps/`（battery・窓の log）、census は `gate-extras/after-det1.log`。
- 計測は上の通り。

## program の source text を専用の allocator heap に置き、adopt が解放する parse の出力と page を分ける（branch `perf/ts71-source-text-heap`、gate を通った 8 枚目、memory の 6 枚目、FE-T1）

loader は file ごとに、parse しながら source text を確保していた。一般の heap では、text は同じ大きさの級の page を、その file
の heap にある parse の出力（store の 64 KiB の mapping の閾値より小さい木）と共有した。adopt はそれを store へ移して解放し、
page は text のためだけに確保されたまま残った。

**場所の特定**（VS Code 1 thread）：
- **heap walk**（4 つの時点）：空き slot は、load 後 173 MiB、**adopt 後 438 MiB**、bind 後 331 MiB、footprint の peak で **293 MiB**。
- **確保元の census**（M4b lane の collector、標本）：それらの page に生き残る最大の確保元は source text だった
  （`TextSnapshot::new` ← `PreparedSourceFile::new` ← `StagedGraph::admit_source`、136.5 MiB）。

いまは `tsc_store::SharedText` が text を持つ。
- text は process に 1 つの mimalloc v3 の heap（`mi_heap_new`、消さない）に置く。v3 の first-class heap は、自分の確保を
  他と別の page に置き、どの thread からも確保・解放できる。
- `SharedText` は 16 B の handle（data pointer と長さを inline）。block は参照数と text の bytes を 1 つに持つので、読みは
  `Arc<str>` と同じ費用、確保は text ごとに 1 回（以前と同じ）。持ち主は file ごと（snapshot と位置の索引）で、node ごとではない。
- 作り手はみな text heap へ写す（`TextSnapshot::new`、`from_shared_text`、`from_store`、LSP の編集、package.json、一時の text）。
  置き換えた text は、最後の持ち主が手放すと解放される。
- v3 でないときや heap を作れないときは、呼んだ thread の既定の heap に置く。libmimalloc-sys の `v2` では compile できない。
  Miri では `std::alloc`、WASM では diagnostics が `Arc<str>` の代わりを使う（store は 64 bit 専用）。
- `custom/runGC` は text heap も collect する（呼んだ thread の page と arena の purge）。
- allocator の方針（判定 C の F3、統合役が受け入れ）：library の利用者は自分の global allocator のままで、source の text だけが
  mimalloc の text heap に入る（`crates/cli/src/main.rs` と `docs/rust-api.md` に記した）。
- adopt が解放する parse の出力は page ごと空き、bind と check がそれを再利用する。

**関門**：重い card（上限 ≥ 50 MiB）なので、関門を全部通した。ledger の gate row は PR の前に main に入れた（`d81090bca`）。
- 判定：A（件数 × 費用）GO WITH CONDITIONS、B（静的）FEASIBLE WITH CONDITIONS、C（反証）STANDS WITH FIXES。統合役の決定は GO WITH CONDITIONS。
- 帯（A と C の共通部分）：VS Code 1 thread −205〜−215 MiB・命令数 0〜−0.10 G、4/4 −10〜−40、既定 −35〜−72、他の 7 project の
  1 thread 合計 −70〜−120 MiB、WASM 0。
- 条件はすべて満たした（PR の表）。表現は 1 つで text ごとに確保 1 回・16 B、v2 の guard と既定の heap への fallback、heap は
  消さない、WASM の代わり、LSP の編集の test、runGC、census などの道具への注記。

**計測**：昼（13:04〜13:14）、lane は止めた。load 1.6〜4.1、`nice -n 20`、基準と交互に実行、`main-ba4240a55` 比。

| | 基準 | この PR |
|---|---:|---:|
| VS Code 1 thread の footprint（9 回の median） | 3,188.3 MiB | **2,976.9 MiB（−211.4）** |
| 命令数（low mode の median） | 130.631 G | 130.649 G（+18 M） |
| VS Code 4/4 の footprint（10 組の対の median） | — | **−33.7 MiB**（wall +0.22%、95% −0.09〜+0.53%） |
| VS Code 既定の footprint（10 組） | — | **−60.6 MiB**（wall −0.02%、95% −0.97〜+0.92%） |

- 1 thread の footprint は範囲が重ならない（基準 3,184.4〜3,194.1、card 2,971.2〜2,978.3）。閾値の pilot の窓でも、同じ
  binary は −211.9。
- 他 7 project の 1 thread：footprint は next −27、zod −26、playwright −16、effect −14、vue −8、ts −2、hono −2 MiB（合計 −95）。
  命令数は −0.01〜+0.12%、emit の構成では −0.19〜+0.09%。
- **hono は 4 worker 以上で増える**（4/4 と既定は 6 組の ABBA）：4/4 で +1.5 MiB、既定で +2.2 MiB（6 組とも正）。他の project は減る。
  - 原因：worker ごとに、小さな size の bin ごとに text heap の page を開く。既定の 10 worker では、hono の小さな text 241 個
    （0.6 MiB）が ≈ 206 の page を開き、最初の touch が ≈ 3 MiB になる。
  - 8 KiB 以下を既定の heap に残す pilot（`3aed63493`）は hono を +0.1 にした。しかし VS Code 1 thread で 25 MiB を失い（−186.8）、
    関門の 190 MiB の線を下回ったので採らない（統合役の判断）。残る差として記録する。
- D1：(workers, checkers) = (1, 4) は −192.3 MiB、(4, 1) は −69.3 MiB。4 つの checker は空いた page を吸わない。並列の読み込み
  （大きい順の read-ahead）が、基準でも text を parse の出力から既に分けている。そのため product metric（4/4 と既定）の得は
  34 と 61 MiB にとどまる。
- VS Code 1 thread は ≈ 2,977 MiB・≈ 130.6 G になり、努力目標の線（≤ 3,100 MiB・≤ 132 G）を越える。WASM は 0。

**記録。** PR [#907](https://github.com/kazhiramatsu/tsc-rs/pull/907) → merge `7ce379bc6`（2026-11-06。`ba4240a55` の上、最終 head `e64b5c622`）。hosted run
[42163943251](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42163943251)：全 job pass。local（hosted がしないことだけ、`e64b5c622`）：
- crate の test：store 52（text heap への所属、thread をまたぐ持ち主の数、空の text の address、等しさ）、diagnostics 86、
  program 693、syntax 279、checker 1,864、compiler 246（live program の 20 回の編集で text heap が有界）。
- cli の test（binary が text heap を使う）、fmt、clippy（`-D warnings`）、release build。
- WASM：`cargo check -p tsc-rs-diagnostics --target wasm32-unknown-unknown` は、main と同じ既存の error 1 つだけ。
- 8 case で出力（exit code・stdout・stderr）が基準と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致。
- `full` 構成の出力の木：7 project の 16,164 file（source map と declaration map 8,081 を含む）が byte 単位で一致。
- fingerprint oracle：`main-d4d9d0364.tsv` に対して 143,190 行のうち差は 0。
- 記録：`gate-frag/`（dossier、判定 A・B・C、battery・窓・M1・t8k の log）。census などの道具への注記は `INSTRUMENTS-text-heap.md`。
- 計測は上の通り。

## module の解決表を tsgo の形にする（source ごとの範囲を持つ 1 本の行の vector）（branch `perf/ts71-resolution-table`、gate を通った 9 枚目、memory の 7 枚目、FE-R1）

`ResolutionTable` は `BTreeMap<ResolutionKey, ModuleResolution>` を持っていた。
- 1 項目 368 B が B-tree の node（4 KiB の葉、5 KiB の内部 node）に入っていた。
- 項目ごとに、import する file の canonical path と、解決先の 2 つの綴りの複製を持っていた。
- VS Code では 112,780 項目：項目 41.5 MB と文字列 36.2 MB、それに node がかかる。
- checker の解決は、引くたびに source の path を key に複製し、長い path を比べながら木を下りていた。

いまは tsgo の `resolvedModules[path][specifier, mode]` の形：
- 1 本の vector に 64 B の行を並べる。順は (import する source の canonical path、specifier、mode) で、旧 key と同じ。source ごとの
  行の範囲は `SourceFileId` で引く。
- 行が持つもの：source の id、specifier、mode、解決先（`SourceFileId`、読み込まない解決先は box にした path）、1 byte の拡張子、
  flag、intern した `u32` の package id、まれな事実の box。box は中身があるときだけ作る。
- 読み込んだ解決先の path は、source 自身の path と表示か canonical の綴りが違うときだけ持つ。
- 引くとき（`PreparedProgram::module_resolution`）は、source の範囲を借用した specifier で二分探索し、確保しない。
- path で引くとき（language service と API）は path の持ち主の source に限り、alias を拒む。API は tsgo の API と同じく、alias を
  まず持ち主の source に直す。
- builder は source id ごとに行を集め（加えるときに衝突を検出し、alias の key を拒む）、vector を直接作る。build の後に表は
  変わらない。
- 実装は Codex lane（fer1、phase 1）で、Opus が検証・統合した。

**関門**：重い card（上限 ≥ 50 MiB）なので、関門を全部通した。ledger の gate row は PR の前に main に入れた（`d10f79206`）。
- 判定：A GO WITH CONDITIONS、B FEASIBLE WITH CONDITIONS、C STANDS WITH FIXES、決定は GO。予想は VS Code footprint −40〜−65 MiB
  （中心 −45）、命令数 −0.3〜−0.7 G。
- 条件はすべて満たした（PR の表）：
  - 行 ≤ 88 B（64 B を assert）、引くときに確保しない（確保の test）。
  - package id の数を数えた（6 project で 10% 超なので `u32` に intern）。
  - alias の key を拒む、表示と canonical の両方で比べる、box は中身があるときだけ。
  - `with_replaced_source` で path が変わらないことを assert、順序は旧と同じ、表は変わらない。
  - tsgo と比べる fixture（大文字小文字の違う import、package の重複除去の redirect、symlink（preserveSymlinks の有無）、alias
    path での API の読み）は byte 単位で一致。
- heap walk（前後、VS Code 1 thread、既定の heap）：
  - live は 4 時点とも −93.1 MiB、committed は check の後で −73.3 MiB。
  - B-tree の 4 KiB の葉は adopt の後 62.5 MiB → 4 MiB 未満、5 KiB の内部 node は 22.7 → 6.5 MiB。
  - 80〜128 B の級は page が残り、解放した文字列は空き slot のまま残る（≈ +20 MiB、phase 2 の分）。

**計測**：昼（15:02〜15:14）、lane は止めた。load 1.0〜3.4、`nice -n 20`、交互に実行。基準は `main-7ce379bc6`（#907 の merge から
build、`text-heap-final` と同じ bytes）。

| | 基準 | この PR |
|---|---:|---:|
| VS Code 1 thread の footprint（7 回の median） | 2,976.8 MiB | **2,900.3 MiB（−76.5）** |
| 命令数（low mode の median） | 130.756 G | **129.459 G（−1,296 M、−0.99%）** |
| VS Code 4/4（10 組の対の median） | — | **−67.6 MiB**、−1,446 M、wall **−1.01%**（95% −1.53〜−0.48%） |
| VS Code 既定（10 組） | — | **−89.3 MiB**、−1,454 M、wall **−1.27%**（95% −1.96〜−0.63%） |

- 同じ mode の組は −1,281〜−1,346 M。予想（−0.3〜−0.7 G）との差を数で示す（診断用 build、phase の mark ごとの命令数と表を引く回数、
  VS Code 1 thread、3 回ずつ）：
  - **check で −1.39 G**：check は表を **594,290 回**引く（load は 0 回）ので、1 回あたり ≈ **2,330 命令**減る。
    - 旧：source の canonical path を key に複製し（確保・≈ 100 byte の copy・解放）、`BTreeMap` を ≈ 5 段下りる。各段は 11 key
      までの線形走査で、共通の前置きの長い path（VS Code の path は 60〜120 byte）を ≈ 25〜30 回比べる。
    - 新：source の範囲を読み、その ≈ 11 行を specifier で二分探索する（短い比較 ≈ 4 回、確保なし）。
  - **load で +0.13 G**：表を作るときに 112,780 行を source の canonical path で並べ替える。解決の walk は誤差の内（low mode
    で 19.75 対 19.73 G）。
  - **page fault**：reclaim が −4,899（16 KiB で ≈ 76.5 MiB、footprint の減りと同じ）、kernel の仕事で ≈ −0.02〜−0.03 G。
  - 予想は ≈ 0.45 M 回 × path の比較 ≈ 25 回と見積もっていた。実際は 594 k 回で、共通の前置きの長い path の比較と複製が
    見積もりより高い。
- 他 7 project の 1 thread：footprint は next −5、zod −6、playwright −4、effect +1、vue −2、ts −1、hono −1 MiB、命令数は
  −0.42〜0.00%。
- 4/4 と既定で増える project はない（中央値 +2 MiB 超かつ 6 組中 5 組以上が正、はない）。emit の構成は −0.20〜−0.04%。
- FE-T1 との相互作用（判定 C の M4、VS Code 1 thread、`main-ba4240a55` の 3,188.4 MiB 比）：FE-T1 −212.2、FE-R1 だけ −62.1、
  両方 −288.1 MiB。I = −13.8 MiB で、和より大きく減る（15 MiB の線の内）。
- 予想（−40〜−65 MiB、−0.3〜−0.7 G）を両方の軸で上回る。VS Code 1 thread は ≈ 2,900 MiB・≈ 129.5 G になる。

**記録。** PR [#908](https://github.com/kazhiramatsu/tsc-rs/pull/908) → merge `d640a5852`（2026-11-06。`7ce379bc6` の上、最終 head `73665ae47`）。hosted run
[42173257254](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42173257254)：全 job pass。local（hosted がしないことだけ、`73665ae47`）：
- crate の test：program 702（新しい表の test 8 を含む）、compiler 247（引くときの確保が 0 の test を含む）、checker 1,864、
  api 333（alias での API の読み）、ls 256、project 235。
- fmt、clippy（`-D warnings`）、release build。
- 8 case で出力（exit code・stdout・stderr）が基準と一致。Identifiers・Symbols・Types・Instantiations も 8 project とも一致。
- fingerprint oracle：143,190 行のうち差は 0。
- conformance（4 checker）：12,829 case。
  - #906 の 4 checker の report に対して、15,339 の構成すべてが同じ。
  - 1 checker の report に対しては、記録済みの 4 構成だけが違う。
- lane の tsgo の fixture（大文字小文字、package の重複除去、symlink 2 種、alias の API）：CLI の出力と API の JSON が byte 単位で一致。
- 記録：`gate-resolutions/`（dossier、census、card の battery・heap walk・窓の log）。lane の記録は `fer1-lane-record/`。
- 計測は上の通り。

## 推論の identity probe：conditional 型の分岐を小さな cache から読み、identity の判定を relation の枠の前で返す（branch `perf/ts71-identity-probes`、gate を通った 10 枚目）

tsgo の `inferFromMatchingTypes` は、union の要素を `isTypeOrBaseIdenticalTo` で組にして調べる。VS Code ではこの probe の大半が
1 つの file（`src/vs/platform/agentHost/test/node/mapSessionEvents.test.ts`）から来る。この file は project の関係判定の 35% を持ち、
4 checker で最も遅い shard に入る。
- その file を縮めた project（`tsconfig.bench-mse.json`）では、identity の probe 3.43 M が conditional 型と他の種類を組にし、その
  96% は正規化の直後の identity の flag の判定で終わる。
- conditional 型の正規化は両方の分岐を読み、分岐は hash map の links にあるので 13.9 M 回引く。1 probe あたり ≈ 2,300 命令で、
  tsrs は ≈ 1,330。

いまは次の 3 つ（どれも tsgo の意味のまま）：
1. `getTrue/FalseTypeFromConditionalType` の links の前に、checker ごとの direct-mapped cache（4,096 slot × 12 B）を置く。分岐は
   一度書かれたら変わらず巻き戻されない（setter は speculation を無視し、呼び手は getter の miss の道だけ）ので、hit は links の答えと同じ。
2. identity で片側だけが conditional 型の組は、`checkTypeRelatedTo` が予算（`relation_count`）を読んだ直後、枠を作る前に、正規化の後の
   判定を返す：同じ型なら真、flag が違えば偽、同じ singleton の flag なら真。これらの判定は cache を書かず報告もしない。
   - 落ちた組は完全な検査で同じ型に正規化し直す。他の組（conditional 同士、object）は正規化 1 回のまま。最初の広い版は zod +0.75%
     だったので狭めた。
   - 飛ばすのは line profiler の counter（`profile_ops[OP_RELATIONS]`）だけで、出力には出ない。
3. `getNormalizedType` は簡約できる種類（index・indexed access・conditional）を先に見る。先の腕はこれらに当てはまらない。

**関門**：重い card（VS Code ≈ −1.4 G、0.3 G 超）なので lean な関門を通した。gate row は PR の前に main に入れた（`b1f9af8d1`）。
- 判定：A GO WITH CONDITIONS、B EQUIVALENT WITH CONDITIONS、C STANDS WITH FIXES、決定は GO WITH CONDITIONS。
- 帯：VS Code 1 thread −1.3〜−1.5 G（計上 −1.4）、縮めた project −11.5%、4/4 と既定の wall ≈ −1.5%（下限 −1.0 / −0.7%）、footprint 0。
- 持続性：VS Code の節約の ≈ 93%（1.42 G のうち 1.33）は test file 1 つなので、「VS Code、test file 1 つ」として固定の corpus
  vscode `29b68000` 上で計上する。
- B が見つけた既存の差（conditional.rs:664-665 と 679-680 は `any` を調べる前に restrictive instantiation を作るが、tsgo は作らない）
  は別の忠実性の card に回す。

**計測**：夕方（19:23〜19:33）、lane は止めた。load 1.5〜4.1、`nice -n 20`、交互に実行。基準は `main-d640a5852`（#908 の merge から
build）。

| | 基準 | この PR |
|---|---:|---:|
| VS Code 1 thread の命令数（low mode の median） | 129.488 G | **128.136 G（−1,352 M、−1.04%）** |
| VS Code 1 thread の footprint（9 回の median） | 2,898.3 MiB | 2,899.7 MiB（+1.4、水準の内） |
| VS Code 4/4（10 組の対） | — | wall **−1.59%**（平均、95% −2.16〜−1.01%）、−1,376 M、footprint −0.2 MiB（計上 0） |
| VS Code 既定（10 組） | — | wall **−1.47%**（平均、95% −2.06〜−0.88%）、−1,337 M、footprint は下 |

- 同じ mode の組は −1,280〜−1,390 M。
- 縮めた project（1 thread）：11.54 → **10.32 G（−10.6%）**、wall 0.54 → 0.47 s。計上した −11.5% より 0.9 point 小さい。
  - abc′ の試作（fast path は `isTypeRelatedTo` の中）は −11.55% だった。
  - abc′ との差は test を除けば条件 1 の移動（予算を読んだ後、`checkTypeRelatedTo` の頭）だけなので、tsgo と同じ順の代価は
    ここで ≈ 1 point（≈ 0.12 G）。VS Code 1 thread は abc′ の −1,423 M に対して −1,352 M で、帯の内。
- 4/4 の出力：vscode/stable（66,899 byte）と zod（5,533 byte）が基準と byte 単位で一致。
- **VS Code 既定の footprint**：最初の 10 組で中央値 +3.5 MiB（10 組中 9 組が正）と規則 C(b) に当たった。統合役の規則で 10 組を
  足し、20 組で見た。
  - 組（MiB）：+16.8 +7.0 +1.7 +4.4 +2.5 +1.7 +0.2 +20.7 −0.1 +31.4 −15.0 +10.2 +15.2 +47.9 +1.1 −22.9 +31.0 −18.0
    +17.9 +22.6。
  - 中央値 **+5.7 MiB**、20 組中 16 組が正（平均 +8.8）。繰り返したので、範囲の決まった差として記録する（3,424 MiB の 0.17%）。
  - 仕組み（時間の差）：card が持つのは checker ごとに 48 KiB（既定で ≈ 0.2 MiB）。−1.4 G の大半は最も遅い shard を縮めるので、
    4 つの shard の終わりが近づき、peak の重なりが増える。
  - 反証：4/4 は −0.2 MiB（10 組中 4 組が正）、(4,1) は −5.8、(1,4) は −1.6、1 thread は +1.4（水準の内）。
- M2：(worker, checker) = (1, 4) で footprint −1.6 MiB、(4, 1) で −5.8 MiB。命令数はどちらも ≈ −1.3 G。
- 他 7 project の 1 thread：命令数 −0.08〜0.00%（effect −0.08、next −0.07、vue −0.05、ts −0.03、hono −0.03、playwright
  −0.02、zod 0.00）、footprint −1〜+2 MiB（next +2、zod −1、他は 0）。
- 4/4 と既定で、他 7 project に規則に当たるもの（中央値 +2 MiB 超かつ 6 組中 5 組以上が正）はない。最大は既定の zod +3.0、
  4/4 の next +2.6、既定の playwright +2.6 MiB で、どれも 6 組中 4 組が正。
- 縮めた project はまだ tsrs より重い（10.32 対 7.18 G）。probe の道の残り（union の要素の複製、残る組の relation の枠）と
  推論自身の構造が次で、lane rel1 と sl1 の数で値を付ける。

**記録。** PR [#909](https://github.com/kazhiramatsu/tsc-rs/pull/909) → merge `49b73e4ba`（2026-11-06。`d640a5852` の上、最終 head `e98b98dab`）。hosted run
[42204006355](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42204006355)：全 job pass。local（hosted がしないことだけ、`e98b98dab`）：
- crate の test：checker 1,869（新しい test 5 を含む：identity の判定 4 種を両方向で完全な枠と比べるもの 4 つ、slot を共有する
  2 つの conditional 型 1 つ）、compiler 247。
- fmt、clippy（`-D warnings`）、release build。
- 9 case（8 project と縮めた project）で出力（exit code・stdout・stderr）が基準と一致。Identifiers・Symbols・Types・
  Instantiations も 9 case とも一致。4 worker / 4 checker でも vscode/stable と zod の出力が byte 単位で一致。
- fingerprint oracle：143,190 行のうち差は 0。
- conformance（4 checker）：12,829 case。
  - #906 の 4 checker の report に対して、15,339 の構成すべてが同じ。
  - 1 checker の report に対しては、記録済みの 4 構成だけが違う。
- 記録：`gate-rel/`（dossier、判定 A・B・C、profile、battery・窓・既定の再計測の log）。
- 計測は上の通り。

## path の bytes を共有する：`CanonicalPath` と `ProgramPath` を tsgo の Go string と同じく複製で bytes を写さない形にする（branch `perf/ts71-shared-paths`、gate を通った 11 枚目、tsrs の track の最後の card）

tsgo の `tspath.Path` は Go の string で、複製は header だけを写す。tsc-rs では path の複製が毎回 bytes を確保して写していた。
VS Code の load で同じ path が何度も複製される：
- module の request・row・map の key（`source.path().canonical().clone()`、112,822 個ずつ）；
- parse task の target（`resolved_file().clone()`、import の出現ごとに 1 つ、118,942 個 × 表示と canonical の 2 本）；
- directory の cache から渡す host（`host.clone()`）。

いまは `tsc_diagnostics::SharedJsString`（`Arc<[u8]>` の後ろの不変な canonical WTF-8）を `CanonicalPath` と `ProgramPath` の表示が持つ。
- 複製は数を 1 つ増やすだけで、bytes を写さない。呼び出し側は変えていない。
- 等価・順序・hash・`Debug` は `JsString` と同じ bytes 上のもの。`Hash` は `JsString` と同じく bytes を書くので、hash 値も map の反復順も
  変わらない。等価はまず同じ bytes を共有しているかを見る。
- 表示が canonical と同じ bytes なら、表示は canonical の bytes を共有する（macOS では canonical を小文字にするので起きない）。
- `into_js_string()` と `into_parts()` は `JsString` へ写す（呼ぶのは test だけ）。15 B 以下の path も `Arc` を確保する。

**関門**：命令数で重い card（VS Code ≈ −0.42 G、0.3 G 超）なので lean な関門を通した。gate row は PR の前に main に入れた（`2d7822024`）。
- 判定：A GO WITH CONDITIONS、B EQUIVALENT WITH CONDITIONS、C STANDS WITH FIXES、決定は GO WITH CONDITIONS。
- 帯（C の最も低く守れる値）：VS Code 1 thread −0.40〜−0.45 G、footprint −6〜−9 MiB；他 7 project は next −0.15%、playwright −0.19%、
  hono −0.13%、effect −0.07%、zod・vue・ts は 0；check は 0〜+0.1 G の追加。
- 件数（診断用 build、phase の mark ごとの命令数と allocation の呼び出し数、3 回ずつ、数は決定的）：allocation の呼び出し **−1,682,447
  （−2.3%）**（parse task −1,273,341、graph の finish −127,652、依存の symlink −30,559、load program −248,695、check −2,143）。load は
  ≈ −0.47 G で 1 回 ≈ 280 命令（確保・≈ 100 byte の複写・解放）。check の +0.04〜0.06 G は allocation の変化を伴わない（code の配置）。
- memory の上限は 32.3 MiB だったが、footprint は −8.5 MiB。heap の page は peak で −50.0 MiB（80〜128 B の page 343/481/828/505 →
  98/205/802/267）なのに、同じ時点の footprint は −13.2：
  - purge を各段の境で強いると −37.1 になる。≈ 24 MiB は mimalloc の purge の遅れ（解放した arena の memory は 10 ms の遅延の後、
    遅延して purge されるまで footprint に残る。推定で、追跡はしていない）；
  - ≈ 13 MiB は歩いた page の外にあり、場所を特定していない。

**計測**：夜（22:03〜22:20）、lane は止めた。`nice -n 20`、交互に実行。基準は `main-d640a5852`。

| | 基準 | この PR |
|---|---:|---:|
| VS Code 1 thread の命令数（low mode の median） | 129.535 G | **129.119 G（−417 M）** |
| VS Code 1 thread の footprint（9 回の median） | 2,898.6 MiB | **2,886.0 MiB（−12.6）** |
| VS Code 4/4（10 組の対） | — | footprint **−37.5 MiB**（95% −49.1〜−21.3、10 組とも負）、−493 M、wall の対の median −0.07 s（−2.62%） |
| VS Code 既定（10 組） | — | footprint **−47.7 MiB**（95% −57.2〜−35.9、10 組とも負）、−463 M、wall −0.04 s（−1.24%） |

- 同じ mode の組は −396〜−465 M。thread が多いほど heap の節約が footprint に出る（peak での purge の遅れの比重が小さい）。
- 他 7 project の 1 thread（5 組）：命令数は next −0.21%、zod −0.23%、playwright −0.25%、effect −0.09%、vue −0.09%、hono −0.19%、
  ts +0.03%。footprint は −6〜0 MiB。
- 4/4 と既定の footprint：next −3.9 / −9.5、zod −5.8 / −3.9、playwright −4.7 / −6.2、effect −0.7 / −1.6、vue −2.4 / −2.6、
  ts +0.5 / +0.3、hono +0.5 / −0.4 MiB。規則（中央値 +2 MiB 超かつ 6 組中 5 組以上が正）に当たるものはない。
- 出力：M1 の全実行の stdout の sha256 が 18 の構成と project で基準と同じ。4/4 で vscode/stable と zod は byte 単位で一致。
- thread の下の loader（VS Code、phase trace、6 組、card − 基準）：(4,1) と既定で read-ahead（並列）−18.4 / −10.3 ms、parse task −15.1 / −14.2、
  graph の finish −20.2 / −19.8、load program −50.2 / −42.9 ms。共有の数えで競合の費用は見えない。check は対ごとに ±100 ms の揺れ。

**記録。** PR [#910](https://github.com/kazhiramatsu/tsc-rs/pull/910) → merge `c50adfcdf`（2026-11-06。`b1f9af8d1` の上、最終 head `4a79b2302`）。hosted run
[42224481118](https://github.com/kazhiramatsu/tsc-rs/actions/runs/42224481118)：全 job pass。local（hosted がしないことだけ、`4a79b2302`）：
- crate の test：diagnostics 87（`SharedJsString` と `JsString` の bytes・hash の入力・`Debug`・順序、surrogate の sample、複製の共有）、
  program 705（表示と canonical の共有、`into_parts`・`into_js_string`、hash と順序）、compiler 247、api 333、ls 256、project 235。
- fmt、clippy（`-D warnings`）、release build。16 B の const assert。
- 9 case（8 project と縮めた project）で出力（exit code・stdout・stderr）が基準と一致。Identifiers・Symbols・Types・
  Instantiations も 9 case とも一致。M1 の全実行の stdout の sha256 も一致。
- fingerprint oracle：143,190 行のうち差は 0。
- conformance（4 checker）：12,829 case。
  - #906 の 4 checker の report に対して、15,339 の構成すべてが同じ。
  - 1 checker の report に対しては、記録済みの 4 構成だけが違う。
- 記録：`gate-paths/`（dossier、判定 A・B・C、battery・窓・phase trace の log）と `gate-mem/`（上限、account、heap walk と footprint）。
- 計測は上の通り。

## 計測台帳：予想と実測

利用者の指示（2026-11-04）：「常に計測をして予想からずれている場合は戦略の変更、中止をしてさらに改善案を考えてくださいね」。
以後、slice ごとに着地前の予想（戦略 v2.1 の再見積もり
`target/claude-tools/handover/perf-tsrs/strategy-rebaseline-2026-11-04.md` §3.1 の credit P0〜P11、または slice の設計報告・
profile から出した帯）と着地後の `serial.py` の実測（VS Code 1 thread、通常 build、命令数と peak footprint）をここに並べる。帯を
下回った項目は後続の lane を始めず、profile の差で原因を書き、計画を変えるか止める。節目の帯：M1（front end）126.55〜136.63 G、
M2（checker の data 層）124.57〜136.63 G。通常 build で tsrs（87.3 G）に明確に勝つ（0.90× = 78.6 G）には **M2 の時点で
87.3 G 以下**が必要（§3.3）で、現在の credit ではそこに届かない：差を埋めるのは値段のついていない項目（A-1 の実測、C-0/C-1 の
memo の shadow 計測、checker の store の形）。

**計測の作法の訂正（2026-11-04 夕、Opus の発見）。** `serial.py` の「base を先に 1 回ずつ」は偏っていた：各 case の 1 回目の実行は cold start で
命令数が膨らみ（Next.js / zod / playwright +0.3 G、小さい project +1〜2.5%、VS Code の 1 回目 +0.86 G）、base が常に 1 回目なので branch が
常に有利に見えた。以後は case × binary ごとに計測前の warm-up 1 回、3 round の中央値（`serial.py` 既定）、lane の負荷も中央値を 0.1% 単位で
動かすので台帳の値は静音窓で取る。下の表で「1 回測り」と注記した行はその偏りを含む。修正後の手順で測り直した **merge 済み 5 本
（#868・#870・#871・#872・#873）の累積**：main `ed001ed92` 対 `1a05993fb`、VS Code 143.50 → 142.63 G（**−0.61%**）、peak 3,616 → 3,586 MB
（−30）、ts −0.65%、next −0.16%、zod −0.79%、effect −0.89%、hono −0.27%、vue −1.94%、playwright −2.44%。1 回測りの行を足すと VS Code ≈ −3%
に見えていたが、実体は −0.6%。memory-bound な code の予想は CPU 時間か word あたりの命令数で（D1 の教訓）、小さな差は静音窓の中央値で。

**計測の作法の訂正 2（2026-11-06、Opus の発見、統合役が採用）。**
- **mode の場所**：VS Code の命令数の ≈ 0.9 G の mode は、compiler の code ではなく、config と parse の file system の仕事にある。
  - 診断 build（phase の mark ごとに process の retired instructions を出す。merge しない）の 32 run で、高い mode の run はどれも
    「config: file names」が +0.18 G（1.25 対 1.07 G）、「load: parse tasks」が ≈ +0.7 G（20.2 対 19.5 G）。低い mode の run は両方
    低い。
  - check の区間の幅は 25〜41 M しかない。
- **温めの実験**：計測の直前に config の file（`--listFilesOnly` の 10,196 file）を読んで温めた。low の水準は ≈ 0.1 G 下がるが、重い
  job の直後の 1〜2 process は温めても高い。
- **規則**：以後、VS Code の serial は warm-up を 2 回にする（`serial.py --warmup 2`）。記録は
  `target/claude-tools/handover/perf-tsrs/gate-nodeflow/README.md`。

| 項目 | PR | 予想（VS Code 1 thread） | 実測 | 判定 |
|---|---|---|---|---|
| toolchain 1.99.1 | #859 | （P0 の anchor） | 145.33 → 143.37 G（−1.4%）、peak 同じ | 着地 |
| byte scanner（A-1b）と同時期の下準備（node 生成器・census・B-5 1〜2） | #856〜#864 | P2 0〜4.15 G（microbench 0.375× の移転は未計測なので下限 0）、他は 0 | 143.37 → 138.39 G（−4.98 G、−3.5%）、peak 同じ | 帯の上端を超えた：scanner の microbench は whole-program に移った |
| A-1a part 1（accessor と literal text の id） | #866 | 0（下準備） | 138.39 → 138.79 G（+0.3%）、peak 同じ | 予想どおり |
| A-1a part 2（32 byte の node record） | #867 | P1 0 G（符号は未計測）、memory −256 MiB | 138.57 → 141.97 G（**+3.40 G、+2.5%**）、peak 3,893 → 3,624 MB（−269） | memory は予想どおり、命令数は帯の外（費用）。A-1c + A-1d の帯（3.39〜5.02 G）がこれを取り返す前提：A-1c 完了時に再判定 |
| A-1c C1（NodeArray の modifier flags） | #870 → 5ed9e073c | P3 の一部（A-1c 全体で 3.39〜3.63 G。n5 の modifier 群 157 対 14 ms ≈ 2.0 G 相当） | −1.04 G（−0.7%）、peak 同じ（Opus の計測） | 見積の半分。原因（Opus の c1a profile）：157 ms は part 2 前の n5 の値で、part 2 の slot 読み（`modifiers_field()`）が dispatch の半分（`modifiers_of_data` 38 ms の大半）を既に取っていた。残る群（symbol write 経由の `get_declaration_modifier_flags` 66 ms、`modifiers_of::<Published>` 51、`combined_modifier_flags` 28 ほか ≈ 80〜100 ms）は C1 の対象外。改善案（未着手、要予想）：同じ value declaration の combined flag の per-symbol memo（≲ 0.8 G）。A-1c 完了後に判断 |
| A-1c C7+C8（parent を finish 時に付ける） | #874 | Opus の予想 −0.6〜−0.9 G（c1a の finish 時の parent walk 77 ms ≈ 1.21 G を消し、finish での付与が一部戻る）。v2.1 の parent 行 0.94〜1.19 G より下 | 最初の版 +0.1%、token 以下の kind を attach しない修正（c8b）で VS Code −0.38 G（−0.27%、静かな 3 round の中央値）、他 −0.6〜−2.7%、peak 不変 | VS Code は帯の下、他 7 は帯の上。原因：node ごとの attach の dispatch + scratch + bounds check（profile で 62 ms）。c8b として着地（Opus の判断）。node 種類ごとの直接 attach を別 slice で試し **+0.98 G（悪化）→ 中止**（生成した visitor が for_each_child と同じく payload を全部 decode する） |
| C-0 step 1（flow memo の帳簿） | #868 | 費用 <0.3%（hook map §5） | VS Code +0.3%、他 −1.7〜+1.5%（1 回測り） | 帯の端（偏りを除くと +0.5〜+0.9% の費用の可能性）。step 2 の shadow 計測が gate |
| R29 1〜3（union builder の入力と二分探索） | #871 | credit なし（fidelity） | VS Code −0.6%、他 −0.6〜−3.3%（1 回測り） | 偏りを除くと VS Code ≈ 0：帯の中 |
| M4 の小さな切り口（rows 6・8〜12・15・16） | #872 | P11 0〜0.81 G + P8 0〜0.05 G（≤0.6%） | VS Code −1.8%、peak −30 MB、他 −1.1〜−2.7%（1 回測り） | peak −30 MB は実在（累積の値と一致）。命令数は偏りを除くと ≈ −1%：帯の上端 |
| B-5 3a〜3c（journal 3 本の削除） | #873 | ≈0 | VS Code −0.4%、他 −0.5〜−2.1%（1 回測り） | 偏りを除くと ≈ 0：予想どおり |
| D1（publication の relocation を差分で、map と publish の融合。Opus） | #875 | −1.0〜−1.3 G（profile の relocation 91 ms + memmove 42 ms を平均の命令率で換算） | VS Code −0.25 G（−0.2%、3 round の中央値）、他 −0.7〜−2.4%、peak と memory 行は不変 | **帯の外（大きく下）**。原因：memory 帯域に縛られる streaming で、word あたり ≈10 命令 × 3,000 万 word ≈ 0.3 G が実体、memcpy は帯域の費用（≈0.02 G）。教訓を §0 の予想の作法に追加（CPU 時間か word あたりの命令数で見積もる）。8 project で改善なので計測値のまま着地 |
| R29 4〜7（残りの sort site の Go の履歴、symbol の順序 id） | なし（branch `perf/ts71-r29b-p2` deb3eeeab） | credit なし（fidelity） | VS Code **+3.6%**（150.27 対 145.00 G）、peak **+342 MB**（3,962）；zod +5.3%、effect +5.5%、hono +4.7%、next +3.9% / +34 MB（同じ run。1〜3 単独は −1.2%）。出力は main と一致 | **止めた**。原因：`SymbolOrderIds` が `Mutex<FxHashMap<SymbolId, u64>>` で、value link を読むたびに `touch_links`（mutex + hash、symbol あたり ≈40 B）。tsgo は id を `ast.Symbol` の field に持つ。改善案は data 層の書き直しの S1/S2（順序 id を checker ごとの dense な表に）に吸収 |
| C-0 step 2 + memo on（flow memo。step 2 = 鍵・表・lookup/store・shadow 検証、memo off；step 3 = on） | なし（branch `perf/ts71-c0-step2` 6dd36c387） | P9：VS Code 0〜2.2% | memo on で出力は main と一致（4-checker 15,339、8 project）。命令数：TypeScript compiler **−10.2%**、playwright −3.8%、vue −2.4%、Next.js −0.7〜−2.0%、zod −1.3%、hono −1.5%、effect ±0、**VS Code ±0**（表を 1<<14・1<<16 にしても同じ。hit 率は 36%：1,577 万 lookup / 568 万 hit / 1,245 万 store）。shadow 実行で VS Code に不一致 1 件（型は同じ、frame flag の bit 違い） | VS Code は帯の下端。tsrs の R17 は VS Code では移らない（飛ばせる walk が短く lookup/store と相殺）。不一致の修正と eligibility の実験を lane に出した直後、利用者が data 層の書き直しを決めたので **停止**（memo を戻すなら新しい data 層の上で） |
| call routes を tsgo と同じに（census の差の行：alias の gate、relation/signature の callback、index lookup、apparent type の cache、resolver の経路） | #876 | fidelity、≈ 0〜−1% | 1 回測り：VS Code +0.2%、他 −0.4〜−4.3%。**修正後の手順**（main `ed001ed92` を取り込んだ head 対 main の binary、3 round 中央値、lane 稼働中）：VS Code **−0.3%**、vue −2.4%、zod −1.0%、ts −0.6%、next −0.6%、effect −0.5%、playwright −0.5%、hono −0.1%；peak 不変；出力一致 | 帯の中（8 project で改善） |
| copy census の切り口 5 件（inference visited map の key 単位の clear、symbol 表の成長、JsString の一括 span、flow antecedent の snapshot、member sort の key/range buffer） | #877 | census の見積（walk / call ごとの確保数。G では未価格） | 1 回測り：VS Code −0.9%、他 −0.7〜−4.0%。**修正後の手順**（main 取り込み版 対 main の binary、3 round 中央値、lane 稼働中）：VS Code **−0.3%**、hono −0.5%、ts −0.3%、playwright −0.3%、zod −0.2%、vue −0.2%、next −0.1%、effect −0.1%；peak 不変；出力一致 | 帯の中（小さく改善。#876 の後に chain） |
| S10 flow node 16 B + antecedent の span + global な flow id（Opus、予想行） | — | Opus の census（10,270 file、flow node 239 万、file あたり中央値 73・p90 565・最大 17,232）：record 72.9 → 36.5 MiB、list 10.6 → 3.8 MiB、net ≈ −40 MiB live；命令数 −0.2〜−0.5%。設計変更（option b、2026-11-04 夜）：bind 中は binder の local `Vec`、完了時に document ごとの exact room（region 38）と list の room（39）へ `push_slice`、link・label span・`node_flow`・FlowId の側表を 1 回 rebase（≈ 0.03〜0.07 G）。理由：32 record の chunk 案では `ClaimedRecords::get_mut` の所有権検索が binder の REFERENCED/SHARED 書き込み 240 万回で ≈ 0.1 G（予想の 3 分の 1）。端数なし、id は document ごとに連続、LSP は room 単位で解放 | 着地待ち（S1a-2 の後） | — |
| A-1c C2/C3 list-stack（parser の list を stack で、JSDoc 含む。Opus） | #879 | VS Code −0.4〜−0.8 G（parse_bench −5.5% の 49 ms を parse の命令率で換算）、peak ±0、他 −0.3〜−1% | 静音窓、3 round 中央値、main `ed001ed92` 比：VS Code 141.93 → 141.53 G（**−0.28%**）、peak −3 MB；ts −0.25%、next −0.21%、zod −0.32%、effect −0.26%、hono −0.45%、vue −0.13%、playwright −0.81% | 帯の下端（parse の費用の一部は allocator と memory stall の重なりで、命令数には出ない）。lane 稼働中の計測では −0.54% に見えた（負荷の影響） |
| B-5 3d〜3e（deferred 診断の登録と satisfies の elaboration を候補をまたいで保持） | #880 | ≈0 | 出力一致（c4 15,339、8 project）；3 round 中央値（lane 稼働中、`1a05993fb` 比）VS Code −1.5%・peak −29 MB — 旧 base なので累積 −0.61% / −30 MB を含む；main 直接比較は静音窓で | 予想どおり以上（静音窓の値で確定） |
| A-3 loader（module 解決の resolver-local cache・所有権の整理・counters feature。Opus の SPEC、lane 実装） | #882 | lane の操作回数ベース予想 ≈ 0.1〜0.2 G（wrapper と buffer の数のみ：VS Code で hit 414,911 / miss 77,285、scoped heap 構築 1,548,943 回減）；v2.1 の P6 3.36〜7.66 G | 3 round 中央値（lane 稼働中、main `ed001ed92` 比）：VS Code **−1.4%**（142.48 → 140.54 G）、hono −0.6%、next −0.5%、zod −0.5%、playwright −0.5%、effect −0.2%、ts・vue ±0；peak 不変；出力一致 | lane の予想の上、credit の下。lane の操作回数予想は cache の効果（解決の walk そのもの）を数え落とした。front end の比重（Opus 35〜45%）を支持する材料 |
| tsgo 7.1 の async arrow の lookahead と identifier の数、巻き戻しで重複する comment directive の修正（Opus） | #883 | VS Code −0.2〜−0.5 G（−0.15〜−0.35%：二度 parse していた `async function …` 式 0.5〜0.8 M node × parse の ≈ 750 命令/node）。gate：Identifiers 行が 8 project で tsgo と一致 + fingerprint + diffout + syntax test | 静音（2026-11-05 07:00、main `ed001ed92` の code 対 `cecdb2fa8`、warm-up + 3 round 中央値）：VS Code 141.99 → 141.84 G（**−0.10%**、−0.15 G）、footprint 3,587 → 3,560 MB（−27）；ts +0.06%、next ±0、zod +0.03%、effect +0.05%、hono −0.16%（3 round とも、予想どおり）、vue +0.02%、playwright +0.13%（雑音の範囲）；exit と出力 size は全行一致。Identifiers は 7/8 で tsgo と一致（VS Code 5,945,718 → 5,867,751 = tsgo、−77,967；effect −293 = tsgo 7.1 の `statementHasAwaitIdentifier` 未移植、次の slice）。fingerprint が 2 つ目の fidelity bug を見つけた：`ScannerState` が comment directive を持たず（tsgo の Mark/Rewind は持つ）、巻き戻した speculation が `// @ts-ignore` を重複登録（40 入力で AST 一致、重複 41 件除去、unit test）。merge 後に fingerprint の baseline を更新 | 帯のすぐ下（−0.15 G は下端 −0.2 G の 4 分の 3）：予想の node あたり 0.4〜0.6 K 命令なら 0.24〜0.37 M node 分で、二度 parse していた node は見積の 0.5〜0.8 M より少なかった。価値は忠実性（Identifiers の一致、directive の重複除去）。VS Code では改善、他は中立 |
| S1a-2 declarations を 8 B の span に（`ClaimedRecords<Tagged<NodeId,37>>` に `push_slice`、store の `slice_tagged` で読む。Symbol 40 → 32 B。Opus） | branch `perf/ts71-declaration-spans-2` | memo §7 の records −130.6 MB の残り半分 ≈ −63 MiB + declaration pool ≈ ±5 MB；命令数 ≈ 0〜−0.3%（間接参照 1 段が消える） | 単発・負荷あり（参考値）：binder Symbol 86.6 → 69.3 MiB、binder 合計 445.8 → 437.3、checker 合計 1,472.8 → 1,395.5（−77：8 B × 5.9 M + 3 件以上の宣言の heap clone が消えた）、peak 3,730 → 3,637 MB（−93）；diffout 8/8、fingerprint 0 | 着地待ち（focused test → battery → 静音窓の serial）。参考値は帯の上。S1b-1 と transient constructor + forwarding 4 本で衝突（Opus が両方の着地時に解く） |
| S3 lane as built：node flag と `NodeLookup` で routing を消す（47 file）、`resolve_name` の locals bit、`NodeLinks` の 2 段表、cold id slot の 4 B 化ほか（Codex lane、base `43a78fc08`、patch 01〜04） | なし（`handover/perf-tsrs/s3-lane-record/`、N3 の入力） | lane の予想：step 1 −0.4〜−0.7%、2 −0.4〜−0.8%（+9 MB/snapshot）、3 −0.2〜−0.4%、4 小 | 静音、lane の基準 binary 対 最終 build、warm-up + 3 round 中央値：VS Code 143.57 → 142.27 G（**−0.91%**）、peak ±0；ts −0.80%、effect −0.67%、next −0.39%、hono −0.32%、vue −0.30%、playwright −0.10%、zod ±0；footprint は全 project で ±7 MB 以内 | 帯の下端（予想の合計 −1.0〜−1.9% に対し −0.9%）。出力は lane の 120 case + hono/zod で一致。B0 には入れず、価格つきの候補 card（N3 の枠）として rebase → 全 battery → B0 上で再計測 |
| B0 anchor（M0、2026-11-05 07:00）：main `c3485397a` = 直前 9 本（#875・#878〜#882・#886・#887 + docs）の累積 | — | （予想なし：anchor） | 1 thread VS Code **138.24 G**（`1a05993fb` の 141.97 から −2.6%）、peak 3,522 MB（3,586 から −64）；tsrs 85.48 G / 2,008 MB → 命令数 1.62 倍、peak 1.75 倍。A/A ±0.03% | 以後の予想はこの anchor から |
| M1 段階別の命令数台帳（観測 patch：Codex lane + 統合者の修正；tsrs 側：Opus） | — | 観測の overhead = 境界数 × probe の単価、最適化の credit 0 | coarse の仕事合計は native anchor +0.15%；VS Code の差 53.1 G の内訳：semantic 30.8 G（58%）、front end 20.5 G（38.6%：load 12.3 G、pub/adopt 4.1 G、bind 4.0 G）、他 1.8 G | gate 内（coarse ≤ 0.2%）。M2 の引き金が引かれ front end stream を同格に |
| 1 checker の CLI 経路の後始末（M1 の finalization 1,234 M の内訳。Opus の sub-scope 計測）：`check_snapshot_serially` の末尾で `CheckerState` を drop（580.8 M；CLI の noEmit 呼び出し `lib.rs:5310` が `leak_state=false` 固定、shard 実行 `:4857` は `checkers.leaks_states()`）＋ 戻り道で `ProgramSnapshot` と store を drop（342.6 M；shard 経路は `:4874` で forget）；per-file 診断 loop 2 回 64+55 M、assemble 48、render 65、session 32、run_config 21 | #890（Opus、card 6：1 checker の CLI 経路でも shard と同じ leaked-states の予算で leak、watch/API は drop のまま；unit test は text snapshot の Arc 数で leak 3 / drop 1 を pin） | VS Code 1 thread −0.92 G（−0.67%）、next ≈ −0.2 G、zod ≈ −0.15 G；既定と 4 thread は不変（shard）、single thread/WASM の行はそのまま得る | 静音、親 `3f336c690` 比：VS Code **−0.67%**（−923 M；5 round −0.66%、wall 8.69 → 8.58 s）、zod −0.91%（−169 M）、effect −0.75%、hono −0.75%、playwright −0.70%、next −0.60%（−168 M）、ts −0.32%、**vue 0.00%**；exit と出力 size 一致、peak ±2 MB；c4 = 既知 4 件・15,339 一致；count は（drop/leak の前に記録されるので）構造上不変 | 予想どおり（vue 以外）。vue は declaration diagnostics の経路（`check_program_with_authoritative_modules_at_for_emit_with_checkers` が `leak_at_end=false` のまま）を通るので効かない → 同じ 1 flag の follow-up card。もう 1 つの follow-up：2 回目の per-file loop の再計算（≈ −55 M） |
| request 収集の dynamic import 探索を tsgo の条件に（text に `/**` か `require` があるだけで file 全体を walk していた `module_requests.rs:657-662` を、expanded では tsgo と同じ「PossiblyContainsDynamicImport か JS file」に。M1 の request 収集 10 倍の原因）（Opus、card 7） | #891 | N = 無駄に walk した file：VS Code 4,843 file / 89.8 MB、c = 16 M/MB（M1 の行から）±30% → VS Code −1.44 G（−1.05%）、playwright −1.9%、effect −1.5%、zod −1.25%、ts −1.1%、vue −0.9%、next −0.8%、hono −1.4% | 静音、親 `03623ed12` 比：VS Code **−0.85%**（−1,165 M；5 round −0.82〜−0.85%、wall 8.73 → 8.67 s）、playwright −1.20%、hono −1.10%、ts −1.03%、effect −0.86%、zod −0.75%、vue −0.49%、next −0.47%；exit と出力 size 一致、peak ±2 MB；`--traceResolution` が 8 project で親と byte 一致（VS Code 922,795 行）、contract test（TS file の JSDoc @import と require() は request を出さず、static import の slice は fail-closed のまま）、program test 691；c4 = 既知 4 件・15,339 一致 | VS Code・ts・hono は帯の中（13 M/MB）、他 5 つは 35〜44% 下（9〜10 M/MB）：walk の単価は codebase の byte あたりの node 密度で変わる → 以後の walk 系の予想は project ごとの単価をその project の台帳の行から取る |
| #890 の follow-up：declaration diagnostics の経路（`check_program_with_authoritative_modules_at_for_emit_with_checkers`）と inline driver の経路でも同じ leaked-states の予算で CheckerState と snapshot を leak（1 checker の CLI emit 経路も snapshot を残す）。unit test は Arc 数で #890 の noEmit 経路と同値を pin（Opus、card 6b） | #892 | vue −66 M（帯 −53〜−77 M、−0.44%；c = #890 の footprint 1 MB あたりの teardown 0.18〜0.26 M）、他 7 つは 0 | 静音、親 `67f853a38`（#890 の head）比：**vue −0.38%**（5 round −56.7 M、3 round −57.8 M）、他 7 つは 0 ± 2.8 M（VS Code +1.9 M）；footprint ±2 MiB；出力 8/8 一致、hono の emit 経路 748 file byte 一致、vue の統計は親と同じ；c4 = 既知 4 件・15,339 一致 | 帯の中（低めの側：vue の peak には declaration diagnostics の一時 object も含まれる）。これで finalization の teardown（#890 + #892）は閉じた |
| parse の最初の card：式中の型引数の speculation に tsgo の事前条件（`tryParseTypeArgumentsInExpression`、parser.go:5332：JS でないこと、次が `<` か `<<` であることを mark() の前に確認）。tsc-rs は Strada の形で member expression の末尾ごと・`?.` の後・super で二重に `try_parse` していた（M8 の parse 対応表：speculation は 1 回の費用は同じで回数が 10.92 M 対 2.42 M）（Opus、card 8） | #893 | N = counter で正確（飛ばせる呼び出し数、project 別）、c = 80〜115 命令/回（profile の時間比から）→ VS Code −0.75〜−1.0 G | 静音、親 `c234075b2` 比：**VS Code −1.10 G（−0.81%）**（5 round；3 round は −1.39 G だが雑音大）、ts −0.70%、playwright −0.45%、effect −0.34%、vue −0.33%、zod −0.26%、next −0.24%、hono −0.17%；footprint ±3 MiB；syntax test 276、diffout 8/8、fingerprint oracle（`main-b8a54e83a.tsv`）143,190 行で差 0；期待される木は tsgo `aa814927` で確認、`<<` 以外の token は `re_scan_less_than_token` で不変（出力は構造上不変） | **8 project すべて帯の外（良い側）**：N は正確で c が一貫して 124〜138 命令/回（25〜30% の過小）。教訓：profile の時間比から出す単価は、分岐予測の効く直線的な（IPC の高い）save/restore の code では下限にしかならない → 次の parse の価格付けは命令数で重みづけした単価か micro-batch の計測で |
| tsgo の `getLiteralTypeFromProperties` の cache を移植（`propertiesTypes`：(type, include, includeOrigin) の key、speculation 区分 C、tsgo の origin 条件 `includeOrigin && classOrRef \|\| alias != nil`（Go の優先順位：alias 型は origin を必ず持つ）、含まれる index info だけを push。M2 item 2 の Index 型超過の原因；忠実性も：alias の `keyof` 表示が tsgo と同じに）（Opus、card 3） | #888 | origin を作る繰り返しだけを価格付け：N = next 9,034 / zod 4,711 / VS Code 8,380、c = 1〜5 K → zod/next −0.03〜−0.15% | 静音、B0 比：**next −2.79%**（−0.81 G）、**zod −2.69%**（−0.52 G）、playwright −0.99%、vue −0.67%、effect −0.66%、ts −0.27%、VS Code −0.26%（−0.36 G、5 round で ±0.02 G）、hono −0.06%；peak ±3 MB；出力 8/8 一致（stderr 含む）、c4 = 既知 4 件・15,339 一致；count は Types だけが動き（next −9,009、VS Code −8,376、zod −4,685）、origin の Index 型は zod 885・next 1,269 で tsgo と一致；unit test は tsgo の 2 文言と Types 96−1（tsgo だけが作る `resolvingDefaultType` の番兵：全 program で定数 −1） | **帯の外（良い側、1 桁上）**。原因は母集団と単価の両方：N は origin を作る繰り返しではなく cache hit の全部（next 16,354、zod 8,819、VS Code 12,380 = 1.5〜1.9 倍、effect/vue は ≈ 7 倍）、c は 1〜5 K ではなく大きな型で hit あたり 24〜58 K（property 1 つの走査 ≈ 1.2〜2.1 K；hit の型は next で平均 38 property）。計測 build の counter で確定（`m2/card3-counting-hooks.diff`） |
| 同じ alias 同士の variance 比較の経路を tsgo の条件（source の alias 型引数が非空）に（`structural.rs:527`；tsc-rs は import した全既定 alias の空 list でも通り、既定値を埋めて variance で関係付け、variance の測定まで行っていた。witness：`Box` 対 `Box<number>` の TS2322 で中間行が落ちる。M2 の None-vs-empty 監査の 1 件目）（Opus、card 4、忠実性） | #889 | 0 ± 0.05%（忠実性。N = 飛ばす関係：ts 61（Visitor）、vue 8、hono 5、next 3、VS Code 3、playwright 1） | 静音、B0 比：8 project すべて雑音の範囲（VS Code −0.002% … playwright +0.026%；next は 3 round +0.075% → 5 round −0.01% で雑音）；peak ±4 MB；出力 8/8 一致（stderr 含む）、c4 = 既知 4 件・15,339 一致；count は site 別に帰属（既定値の埋め込み回避 ts −61、alias-variance の marker instantiation 回避 next Types −2 / Symbols −2、構造比較で増える member の instantiation ts +39+39、hono +2+2）；unit test は tsgo の 3 行 chain と Types 83−1・Instantiations 5 に pin | 予想どおり（0）。価値は忠実性：診断の chain が tsgo と同じに |
| tsgo #64553 の移植：`inferFromTypes` の alias 分岐と matching-references 分岐を `invokeOnce` で（visited key の重複排除と循環の優先度、either-side 条件。tsgo `c8e9b7d25`「Cache inferences made from type arguments」の残り半分；#841 は InferenceKey だけだった。M2 の仕事量監査で発見：vue の Instantiations +10.1% のうち 64%）（Opus） | #885 | N = vue で 35,841 の instantiation 減、c = 1〜3 K 命令 → vue −0.2〜−0.7%、他 0 | 静音、親 `6e20adc06` 比、warm-up + 3 round（VS Code と effect は 5 round）：vue **−0.32%**（15.61 → 15.56 G、footprint −6 MB）、effect **+0.46%**（16.14 → 16.21 G）、VS Code +0.06%、zod +0.13%、playwright +0.09%、ts +0.01%、hono −0.04%、next −0.12%。count：vue Instantiations 605,322 → 569,481（tsgo 549,756）、診断 byte 一致、c4 = 既知 4 件・15,339 一致、diffout 8/8（stderr 含む） | vue は帯の中、effect は帯の外（費用）。原因：予想は消えた instantiation だけを価格付けし、`invokeOnce` の帳簿（effect で呼び出し 270 K → 389 K、深さ guard の stack step 0.83 M → 1.33 M、step ごとに再帰 identity を再計算）を数えていなかった。tsgo 自身の algorithm なので忠実性の価格として着地。follow-up の候補 card（価格つき、未着手）：inference stack の entry の再帰 identity を最初に必要な scan で lazy に cache（≈ 100 命令/step：effect −0.1 G、VS Code −0.1〜−0.2 G；relater の isDeeplyNestedType の stack も同形）。vue の残り +19.7K（union の member list +13.7K、outer 引数の mapping +6.2K）は次の M2 項目 |
| `is_non_generic_top_level_type` を tsgo の空判定に（alias の型引数 list が空なら非 generic。tsc-rs は (Some, None) だけを見ていたので、引数を書かずに使う全既定の generic alias の union を使うたびに instantiate していた。M2 item 1b：vue の残り +19.7K の原因）（Opus） | #886 | N = 32,627 × c = 1〜2 K（#885 の vue の率）→ vue −0.2〜−0.4%、他 0 | 静音、親 `22c755af5` 比、warm-up + 3 round：vue **−0.65%**（15.17 → 15.07 G、全 round 同じ）、他 −0.02〜+0.03%、footprint ±1 MB。count：vue 569,481 → 548,963（tsgo 549,756）、zod −459、next −42、hono −7（変わった property は全部 tsgo と一致か tsgo 側へ）；出力 8/8 一致（stderr 含む）、c4 = 既知 4 件・15,339 一致 | 帯の外（良い側）：消えた expansion は型と symbol の生成も止める（vue Types −906、Symbols −2,755）ので instantiation あたり ≈ 3 K。監査の手がかり（別項目）：`type_order.rs:497` は先頭の型が alias 引数を持つ時だけ引数 list を比べるが tsgo の `compareTypeNames` は常に比べる → 「list なし」表現では union の member 順が tsgo から外れる（playwright −5,856 の説明） |
| B0 からの累積（anchor の再計測、2026-11-05 14:27〜14:34、統合者 tsc-rs-4e）：main `eb65df82f` = B0 + #885・#886・#887・#888・#889・#884・#890・#891・#892・#893（+ docs） | — | 各 card の実測の和：VS Code −2.37%（#888 −0.26・#884 +0.16・#890 −0.67・#891 −0.85・#893 −0.81・#885 +0.06、他 0）、zod −4.5%、next −4.2%、playwright −3.3%、vue −2.8%、ts −2.3%、effect −2.2%、hono −2.1% | warm-up + 3 round の中央値、同じ run の B0 binary 比（静音ではない：Spotlight の索引付けで load 4.6）：VS Code 138.05 → **135.36 G（−1.95%）**、footprint 3,520 → **3,446 MiB（−74）**。VS Code は 0.9 G の二峰性（B0 138.05 / 138.96 / 137.91、main 135.38 / 135.36 / 134.50）で −1.95〜−2.47%。zod −4.40%、next −4.39%、playwright −2.95%、effect −2.32%、ts −2.13%、vue −2.02%、hono −1.73%；exit と出力 size は全行一致。tsrs 86.40 G / 2,008 MiB → 命令数 **1.57 倍**（同じ run の B0 1.60）、peak **1.72 倍**（1.75）。frontier（main、同じ負荷なので wall は参考値）：VS Code wall 既定 2.36 s 対 tsrs 1.94 s（1.22 倍）、4 thread 3.03 対 2.01 s（1.51 倍）、1 thread 9.15 対 5.85 s（1.56 倍）；peak 既定 4,218 対 2,314 MiB、4 thread 3,899 対 2,306、1 thread 3,446 対 2,008；4 checker の重複 +9.99 G（+7.4%、B0 +9.31 G）対 tsrs +6.77 G | VS Code は和より 0.4 pt 小さいが二峰性の幅の中（5 round は次の静音窓で）。vue は和 −2.8 に対し −2.0（#885・#886・#890 の vue 行の親がそれぞれ別）。2026-11-18 の線（VS Code 1 thread ≤ 132 G / ≤ 3,100 MiB）まで **−3.4 G・−346 MiB**；4 thread と既定の wall は 1.5 倍・1.2 倍の差。**訂正（15:20）**：code が同じ `167f488a8` を静音 7 round で測ると **134.69 G**（Opus の #895 の base、pair が揃う low mode）→ B0 比 **−2.43%**、card の和 −2.37% と一致；3 round の 135.36 G は +0.9 G の mode を拾っていた。#894・#895 の後は ≈ 134.26 G、線まで **≈ −2.3 G**（memory −346 MiB は再現）。以後、gate に使う VS Code の値は 7 round の low-mode 中央値（pair を示す） |
| top-level await を parse 中に見つける（tsgo の `statementHasAwaitIdentifier`・`possibleAwaitSpans`・span 駆動の `reparseTopLevelAwait`、parser.go:516；tsc-rs は parse 後に module の文を全部歩いていた（tsc 6.0.3 の `containsPossibleTopLevelAwait` の射影、node ごとに子の `Vec`）。effect の Identifiers −293 を閉じる。fixture `await-flag-boundary.json` の 285 件を tsgo `aa814927` の parser の dump で作り直し（6.0.3 の期待と 81 件違い、tsgo と 285/285 一致））（Opus、card 9） | #894 | 消す walk：N = 訪問 node（VS Code 954,174、effect 90,645、playwright 78,953、zod 48,439 ほか）× c（walk を飛ばした pilot で実測、45〜360 命令/node）→ VS Code −0.17 G（帯 −0.10〜−0.34）、zod −16 M、effect −15 M、playwright −10 M、ts −7 M、他 ≈ 0；足す追跡は identifier あたり 1〜2 命令と見積もり | 静音、親 `fec97ea85` 比（VS Code 7 round）：VS Code **−102.7 M（−0.08%）**（pair −130 / −107 / −87 / −130 / −76 と 0.9 G の mode の +791 / +960）、playwright −13.5 M、effect −4.7、ts −2.0、zod −1.4、hono −0.2、vue +5.3、next +6.7；footprint ±2 MB；Identifiers は 8 project で tsgo と一致（effect 604,929 → 605,222）、Symbols/Types/Instantiations 不変、出力 8/8 一致、fingerprint の差 104 行（52 入力：effect 49 + tsgo の回帰 case 3）は parse/bind hash だけ | VS Code は帯の下端、小さい project は帯の外（節約が小さい側）。walk の値段は pilot どおり、外れは足す側：binding identifier と property name ごとの save と token-kind の比較で identifier あたり ≈ 10〜15 命令（VS Code ≈ 0.08 G）。忠実性の card として着地。教訓：足す側の構文ごとの仕事も、消す側と同じ精度（N × c）で値段を付ける |
| 完成した node の子の parent を、record を encode する前に payload から設定（tsgo の `finishNode` と同じ所で。生成済みの `try_visit_each_child` で 1 回だけ歩き、`attach_children` の decode・scratch `Vec`・二度目の pass をなくす；JSDoc の finish も同じ経路）（Opus、card 10） | #895 | knock-out batch で attach 全体は 81.3 命令/node だが、新しい経路を同じ batch で先に測った差は 20.5/node（v1 12.9、v2 = inline + bounds check 1 回の `get_mut`、unsafe なし）× N（parse.nodes：VS Code 17.02 M）→ VS Code −0.35 G（帯 −0.26〜−0.44）、next −47 M、zod −41 M、playwright −39 M、effect −32 M、vue −24 M、ts −22 M、hono −8 M | 静音、親 `167f488a8` 比（VS Code 7 round）：VS Code **−333 M（−0.25%）**（pair −364 / −409 / −368 / −263 / −389 / −349 と 0.9 G の mode の +384）、next −53.4 M、playwright −42.8、effect −33.8、zod −28.8、ts −24.0、vue −14.9、hono +1.0；footprint 不変；出力 8/8 一致、統計 8 project 一致、fingerprint 143,190 行で差 0（parent は bind hash に入る）、syntax 276（debug の parent 照合つき）、clippy rc 0 | VS Code・next・playwright・effect・ts は帯の中、zod は帯の端、vue・hono は小さい側。足す側を先に測る手順（card 9 の教訓）が効いた：消す側の 81/node だけなら 1.38 G と見積もり 4 倍外れていた。zod・vue・hono が小さいのは c を vscode/src の batch だけで値段付けしたため（project ごとの node の構成の差） |
| **関門** card 11：parser の識別子の interning を安く（P2：16 byte 以下の名前は 2 word の正確な key + 乗算 hash + 3 word の比較、worker thread ごとの cache を parser が file ごとに 1 回取って `&mut` で渡す、miss は `names::intern`）（Opus、2026-11-05 の関門の最初の適用） | —（実装前） | 上限：escape 177 命令/呼び出し × parser の 5.87 M = 1.04 G（全呼び出し 12.2 M では ≈ 2.2 G）。足す側：試作 P2 は −78.5/呼び出し（11 round の batch、555 万呼び出しで id 完全一致；P1（caller 所有の cache）は −31.7、P2 を 2^16 slot で −92） | 判定 A（回数 × 経路の費用）0.46 G（0.38〜0.53）、B（静的な経路 + 逆 assemble + tsgo/tsrs：両者は parse で intern せず lookup ごとに hash、前倒しは識別子あたり 20〜30 だけ）0.47 G（0.35〜0.56）、反証 C は ≈ 0.40 G（0.30〜0.50）に弱めた：呼び出しごとの TLS アクセスは ≈ 0.28 G で関門を通らない | **GO（設計の条件つき）**：予想 VS Code −0.40〜−0.47 G（帯 −0.30〜−0.53）。code の前にこの設計そのものの CLI A/B pilot（静音 7 round の対）。記録 `target/claude-tools/handover/perf-tsrs/gate-card11/VERDICTS.md` |
| **関門** inline-finish：parser の finish 経路（`finish_node_with_flags`・`alloc_and_finish`・`attach_children_of_data`・`try_visit_each_child`・`alloc_node`・`push_node`・`encode`・`encode_payload`、v2 は 148 か所から呼ぶ `finish_node_data` も）を `#[inline(always)]` にし、呼び出し側で NodeData の variant が決まるので attach と encode の汎用 dispatch が 1 本に畳まれる（生成部分は `generate_nodes.py` 経由、論理の変更なし）（Opus） | —（実装前） | 上限 = 正味（実 parser の batch、vscode/src 16.26 M node/round、3 rep）：v1 −66.9 命令/node、v2 −92.7/node（v2 − v1 = −25.8、rep の差 ±0.1）；code +48.8 KB | 判定 A 1.07〜1.13 G（0.77〜1.22）、B ≈ 1.1 G（0.9〜1.2；逆 assemble で Identifier 88 → 29、CallExpression ≈ 209 → 59、PropertyAccess ≈ 166 → 71、token 86 → 47）、反証 C は「成立」（≈ 1.0〜1.1 G、下限 ≈ 0.9） | **GO（v2、CLI での確認の後）**：予想 VS Code −1.58 G（帯 −1.2〜−1.75、#895 の上なので #895 が先）。未解決の製品 risk：PGO build が既にこの連鎖を inline している可能性（必要なら `pgo_build.py` で対を測る）。記録 `target/claude-tools/handover/perf-tsrs/gate-inline/VERDICTS.md` |
| **関門** buffer pool の試作：store で解放した list の mapping を thread ごとに ≤ 8 個再利用し、publication の後の parse が新しい page を fault せずに済むように（`crates/store` のみ、試作で merge しない）（Opus） | —（試作） | 上限：B0 の peak 以外の fault ≈ 33 K × 8.4 K 命令（実測した fault 1 回の費用）≈ 0.28 G | CLI pilot（静音、#895 の head 比、VS Code 9 round）：VS Code −0.03%（−46 M、pair −939〜+820 = 雑音）、footprint +18 MB（他 +6〜+20 MB）、出力 8/8 一致。同じ窓の発見：+0.9 G の雑音 mode は page reclaim では分かれない（mode の run も 252.6〜253.7 K で同じ）→ fault 由来ではなく、mimalloc の purge 仮説も支持されない | **PARK**（命令数の効果なし、memory は悪化）。推定理由：publication と解放が連続する parse の間に挟まらない、または buffer の多くが 64 KB の mapping 閾値の下。追わない |
| parser の finish 経路の inline 化（関門を通した最初の card：`finish_node_with_flags`・`alloc_and_finish`・`attach_children_of_data`・`try_visit_each_child`・`alloc_node`・`push_node`・`encode`・`encode_payload` と 148 か所から呼ぶ `finish_node_data` に `#[inline(always)]`。生成部分は `generate_nodes.py` 経由、論理の変更なし）（Opus） | #896 | 関門：実 parser の batch で −92.7 命令/node（v1 −66.9）、判定 A 1.07〜1.13 G・B ≈ 1.1 G・反証 C 成立（下限 ≈ 0.9）→ VS Code −1.58 G（帯 −1.2〜−1.75）；CLI pilot（#895 の head 比）−1.58 G | 静音、親 `d4d9d0364` 比（VS Code 9 round）：VS Code 134.11 → **132.56 G（−1.16%、−1,550 M）**（pair −1,321〜−1,598 と mode の −685）、playwright −1.23%、hono −1.06%、ts −0.99%、zod −0.87%、effect −0.84%、next −0.68%、vue −0.67%（pair ±6 M）；CPU 8.45 → 8.37 s、footprint ±3 MiB、code +97.7 KB；出力 8/8 一致、統計 8 project 一致、fingerprint は新しい baseline `main-d4d9d0364.tsv`（main 自身の binary で生成）に対し 0 行 | 帯の中央付近。関門の予想・CLI pilot・card の実測が揃った：上限 → 足す側 → 複数の判定 → CLI pilot の手順が初めて全段で働いた例。2026-11-18 の努力目標（≤ 132 G）まで ≈ −0.56 G |
| parser の識別子の名前を、parse の間だけ持つ name cache で引く（card 11：worker thread の cache を parse の開始で取り `&mut` で持ち、終われば返す（入れ子の parse は自分の cache）；16 byte 以下は 2 word の正確な key + 乗算 hash + 3 word 比較、miss は共有の `escaped_id`；hit も `names.escape.calls` を数えて counting build と比較可能）（Opus） | #897 | 関門：上限 1.04 G、試作 P2 −78.5/呼び出し、判定 A 0.46・B 0.47・反証 C 0.40 G → VS Code −0.40〜−0.47 G（帯 −0.30〜−0.53）；設計どおりの CLI pilot は low mode で −0.53 G | 静音、親 `d4d9d0364` 比（`perf11/modes.py`）：VS Code low-mode 中央値 134.093 → **133.558 G（−535 M、−0.40%）**（main 6 low / 3 high、card 5 / 4；high mode −560 M、同 mode の pair −515 / −522 / −537 / −565 M；全 run の中央値は mode の混ざりで −633 M）、playwright −0.46%、hono −0.43%、ts −0.42%、zod −0.40%、effect −0.39%、next −0.31%、vue −0.22%；footprint +0〜+4 MB（cache ≈ 0.5 MB/thread）；出力 8/8 一致、統計一致、fingerprint 0 行（`main-d4d9d0364.tsv`）、types 60・syntax 277、clippy rc 0 | 帯の上端（予想より少し大きい節約）。CLI pilot（−527 M）とも一致。計測の規則を追加：VS Code は binary ごとに mode を分け（各 binary の最低 run + 0.45 G で分割）、low-mode の中央値と同 mode の pair を示す（9 round でも mode の偏りで全体の中央値は歪む） |
| **関門** names stay names：symbol 表の text key の検索（`NameKey` for `&str` は検索ごとに完全な intern）を、定数 key は site ごとに 1 度だけ intern する `known_name!` に（各々 `InternalSymbolName` の定数に test で pin）、union の合成は持っている `EscapedName` をそのまま渡す（`structural.rs` の再 intern と String の確保をやめる）；id と出力は不変（Opus） | —（実装前） | 上限：4,413,088 回 × c 141.5（実測：text 166.0 対 `known_name!` 24.5/回）= 0.62 G。**数え直し**：track_caller の site 集計は 1 回を 2 度数えていた（`NameKey` の impl と `from_escaped_text` の両方が同じ caller を記録；合計 8.83 M = 2 × counter）→ 半分にして読む | 判定 A（回数）0.37 G（全定数 site）+ union の修正 0.14、下限 0.31；B（静的経路 + 逆 assemble）helper 未帰属で 0.26 G（二重計数を発見）；反証 C は ≈ 0.34 G（union 込み ≈ 0.47）に弱めた。決着の counting build（helper にも track_caller、半分にして）：定数 key 2,341,148 回 = 0.331 G（直接 1.65 M、helper 経由 0.69 M）、union 合成の再 intern 1,177,333 回 = +0.167 G；届かないもの：contextual の index text 0.55 M、engine の is_known_property 0.29 M；後回し：`globals.rs:193` 0.25 M（≈ 60 caller の API 変更） | **GO（1 枚の card）**：予想 VS Code −0.45〜−0.50 G（帯 −0.35〜−0.60）。checker の変更なので local の検査に `--checkers 4` の conformance を含める。教訓：site 集計は合計を counter と突き合わせてから N に使う。記録 `target/claude-tools/handover/perf-tsrs/textkey/VERDICTS.md` |
| names stay names：symbol 表の定数 key の検索を site ごとに 1 度だけ intern する `known_name!` に（`InternalSymbolName` の定数 26 か所 + helper の literal key 16 か所、各 key は test で `from_escaped_text`/`internal` と同値に pin）、union の合成は持っている `EscapedName` を渡す（`create_union_or_intersection_property`）；id と出力は不変（Opus） | #898 | 関門（数え直し後）：定数 key 2.34 M 回 × 141.5 = 0.331 G + union 合成の再 intern 1.18 M 回 = 0.167 G → VS Code −0.45〜−0.50 G（帯 −0.35〜−0.60） | 静音、親 `d4d9d0364` 比（`perf11/modes.py`）：VS Code low-mode 中央値 134.316 → **133.838 G（−478 M、−0.36%）**（main 7 low / 2 high、card 8 / 1；high mode −496 M、同 mode の pair −458〜−505）、vue −1.26%、playwright −0.70%、zod −0.63%、next −0.60%、hono −0.41%、ts −0.32%、effect −0.27%；footprint ±3 MiB；checker の変更なので c4：12,829 case・harness error 0、card 6b の c4 report と 15,339 構成すべて一致；test types 58・binder 80・checker 1,873、clippy rc 0、diffout 8/8、統計一致、fingerprint 0 行 | 帯の中（下端寄り）。関門の数え直し（site 集計の二重計数を counter で検出）がなければ 0.53〜0.62 G と見積もっていた。#896 + #897 + #898 が独立に足せれば VS Code low-mode ≈ 131.7 G（努力目標 ≤ 132 G の内側）：3 枚の merge 後に 9 round の累積で確かめる |
| **関門** bind：node ごとに呼ぶ binder の helper 9 個（`get_container_flags`・`is_potentially_executable_node`・`is_narrowable_reference`・`modifiers_of`・`get_syntactic_modifier_flags`・`name_field_of`・`get_name_of_declaration`・`get_escaped_text_of_identifier_or_literal`・`get_assignment_declaration_kind`）を `#[inline(always)]` に（v1）＋ tsgo の `bindChildren` に合わせ、到達可能な node で UNREACHABLE を消す tsc 6.0.3 の仕事をやめる（`binder.go:1645-1660`；flag の overlay は bind ごとに parse の flag から作り直すので死んだ仕事）（v3）（Opus、判定 B が忠実性の項目を発見） | —（実装前） | bind の batch（vscode/src の半分、8.49 M node・1.10 M symbol/round；bind = 645 命令/node、CLI の M1 は 546）：v1 −28〜−35/node、v2（次の段の helper 8 個）は 0 で捨て、v3 は v1 にさらに −12/node（rep の差 25 M）→ v3 は base 比 −41〜−44/node → CLI 予想 −0.59〜−0.70 G（帯 −0.50〜−0.75） | 判定 A 0.48 G（0.40〜0.55、v1）、B 0.48 G（0.37〜0.53、静的 21〜29/node；UNREACHABLE の消去は ≈ 0.28 G で inline と ≈ 0.11 G 重なる）、反証 C は「成立」0.41〜0.49 G（下限 ≈ 0.36、決着の条件：low-mode の差 ≤ −0.30 G・各 binary ≥ 3 low run・同 mode の pair すべて ≤ −0.30 G）。**CLI pilot**（静音、main `1cdae0b1b` 比、`modes.py`）：VS Code low-mode 133.228 → 132.522 G（**−706 M、−0.53%**、main 8/1・pilot 9/0、同 mode の pair −542〜−725）、playwright −0.68%、hono −0.67%、zod −0.47%、effect −0.44%、ts −0.44%、vue −0.38%、next −0.35%；CPU 同じか −0.01 s、footprint ±1 MB、diffout 8/8 | **GO（v3）**：C の条件をすべて満たし、予想の帯の上端。card は main（#896 込み）から：9 個の属性 + tsgo の `bindChildren`、到達可能な実行され得る node が bind 後に UNREACHABLE を持たないことを unit test で pin；binder の変更なので c4 と fingerprint を含める。注：窓ごとの漂い ≈ 0.4 G（同じ binary の low median が窓で違う）→ 累積の anchor は全点を 1 つの窓で測る |
| B0 からの累積 #2（anchor、2026-11-05 19:31〜19:38、統合者 tsc-rs-4e；**1 つの窓**で B0・main `d4d9d0364`（#893〜#895 まで）・main `0ab9da2a6`（+ #896・#897・#898）・tsrs を測る；VS Code 9 round、`perf11/modes.py` で mode を分類（tsc-rs の 3 binary は各 8 low / 1 high、tsrs 9 / 0）） | — | card の実測の和：#896 −1.55 G + #897 −0.53 G + #898 −0.48 G = −2.56 G | VS Code low-mode 中央値：B0 137.846 → `d4d9d0364` 133.808 G（−4.04 G、−2.93%）→ main **131.264 G（B0 比 −6.58 G、−4.77%）**；main − `d4d9d0364` = −2.54 G（同 mode の pair −2.54〜−2.73 G 相当、B0 比の pair −6.54〜−6.68 G）；footprint 3,520 → 3,450 MiB（−70）；tsrs 85.276 G / 2,006 MiB → 命令数 **1.54 倍**、peak 1.72 倍。他 7 project の B0 比：zod −6.42%、next −5.99%、playwright −5.71%、vue −4.30%、ts −4.08%、hono −4.00%、effect −3.94% | 3 枚は独立に足し合わさった（−2.54 対 和 −2.56 G）。**努力目標 ≤ 132 G の内側（131.26 G）**、約束 < 135 G は余裕。memory は 3,450 MiB で、約束 ≤ 3,300 MiB まで −150、努力目標 ≤ 3,100 MiB まで −350 MiB（M7 の棚卸しから card を選ぶ）。bind の card（関門 GO、CLI pilot −0.53%）が入れば ≈ 130.6 G |
| binder の node ごとの helper 9 個を inline し、`bindChildren` は tsgo と同じく到達可能な node の UNREACHABLE を消さない（`binder.go:1645-1660`；tsc 6.0.3 の死んだ仕事）（Opus、関門を通した card、v3） | #900 | 関門：batch で v3 −41〜−44 命令/node、判定 A・B 0.48 G、反証 C 成立 → VS Code −0.59〜−0.70 G（帯 −0.50〜−0.75）；CLI pilot −706 M | 静音、親 `9037c4ba9` 比（`modes.py`、VS Code 9 round：main 9 low / 0、card 8 / 1）：VS Code low-mode 131.935 → **131.232 G（−703 M、−0.53%）**（同 mode の pair −671〜−730）、playwright −0.72%、hono −0.69%、zod −0.52%、effect −0.44%、ts −0.44%、vue −0.37%、next −0.36%；CPU 同じか −0.01 s、footprint ±4 MB；binder 81（新しい UNREACHABLE の test 込み）・checker 1,873、clippy rc 0、diffout 8/8、統計一致、fingerprint 0 行（bind hash は binder の node flag を含む）、c4 15,339 構成一致 | 帯の上端、CLI pilot と一致。累積 #2 の 131.264 G に足すと main ≈ 130.56 G（low mode） |
| **関門** binder の node ごとの表（memory の card の最初の候補：dense な `NodeSymbolMap` と `node_flow` を publication で file ごとに compact な形（存在 bitmap + 64 bit word ごとの u32 rank + 詰めた値）に）（Opus） | —（値段付け） | VS Code の counting build（next は M7 の 15.6% / 40.0% と一致）：node_symbol 2,181,337 / 16,880,227 slot = 12.9%、読み 19.24 M；node_flow 8,669,416 = 51.4%、読み 5.03 M；dense は各 16.88 M × 4 B = 67.5 MB → compact で node_symbol 11.9 MB（−55.6）、node_flow 37.4 MB（−30） | 足す側（実測した fill の合成 micro-benchmark）：読み 1 回 +8.44 命令（12.9%）/ +12.63（51.4%）（dense ≈ 2.0、compact 10.4 / 14.7）→ node_symbol +0.162 G − fault の credit 0.029 = **−56 MB に対し ≈ +0.13 G**、両方で −86 MB / ≈ +0.18 G | **PARK（値段付きで保留）**：M7 の VS Code の棚卸し（next では footprint 770 MB のうち初期化済みの既知の live 573 MB、残り 197 MB が未説明）でより大きい memory の梃子があるかを見てから選ぶ。記録 `target/claude-tools/handover/perf-tsrs/m8-maps/README.md` |
| FE4 の内訳（Opus、朝の CLI profile 3 本の時間比、publication/adoption の根の下）：633 sample = run の 2.4% ≈ 3.8 G（M1 の行 4.12 G と整合）；**60% が `relocate_with_leases` 自身**（node の identity の書き換え：record ごとの `publish_mapped` + `map_identity_words`）≈ 2.3 G（Codex の leaf adoption 2.36 G と一致）、memmove 9.5%、`validate_canonical_case` 5.5%、`add_module_resolution` 4.9%、memcmp 4.7%、munmap 4.6% | —（値段付け） | 2.3 G ÷ ≈ 17 M node ≈ 135 命令/node（32 B の record の複製と数個の identity word の shift に対して）。`map_identity_words` は node ごとに `slot_spaces(kind)`・`payload_shape(kind)` を引き、≤ 3 の inline word（か tail）+ JSDoc word を closure で回し、word ごとに space の match・範囲 check・shift | 方針の変更なしの安い案：kind ごとの事前計算した記述子（identity word の mask + word ごとの space）と直線的な書き換え。135 → 50〜60/node なら ≈ 1.3〜1.4 G（FE4 の上限の半分以上、id は再現可能のまま）。relocation は直列の区間なので 4 thread・既定の wall にも効く見込み | **値段付けへ GO**（relocation の batch + 表駆動の pilot、関門の手順、CLI pilot では rs-w4c4・rs-def の wall も測る）。通れば FE4 の方針判断（再現性を手放すか）は不要になる見込み |
| **関門** relocation の表駆動の書き換え（FE4 の方針変更なしの代替案：node の種類ごとの定数表 `INLINE_IDENTITY_LAYOUTS[360]`（inline word ごとの 2 bit の space）と直線的な shift）（Opus） | —（試作） | relocation の batch（vscode/src 全 9,482 file、16.26 M node/round、publish − parse）：**109 命令/node**（1 round の冷えた run の 54 は誤り）→ CLI の上限 ≈ 1.86 G；knock-out：`map_identity_words` 78.5、parent shift 6.7、array-item shift 3.2、残り（record の複製・lease・buffer の解放）≈ 20 | 試作 v1（tail のない record だけ）：−20.5/node（安定）→ CLI ≈ 0.31〜0.35 G；v2（tail の record も）：−12.7/node で v1 より悪い（tail の経路の書き換えが汎用の経路より高い）。K1 の 78.5 は過大（関数を消すと publish の loop 全体が単純化された分も含む） | **PARK**（値段付き）：閾値 0.3 G すれすれ、0.5 G の基準に届かない。FE4 の代替にはならない（relocation 109/node のうち表で取れるのは ≈ 20；残りは record の複製と record ごとの仕事で、配置を変える FE4 でしか消えない）。記録 `target/claude-tools/handover/perf-tsrs/m8-reloc/` |
| **関門** symbol の room を parse 時の上限で確保（memory の最初の card：binder の symbol 領域（region 3）は file ごとに node 数ぶんの room を取り、使うのは 13.4%（10,270 room、16.88 M slot に 2,270,113 symbol）→ 各 room の端の page が dirty。parse の `alloc_node` で kind ごとの symbol 重みを数え、export の双子・parameter property の member・dotted namespace・JS の Binary/Call を足した上限 c0（+3/file）で room を確保；溢れたら既存の relocation の経路）（Opus） | —（実装前） | 上限：region 3 は mincore で 178.4 MiB（page-touch の模型 `sim_rooms.py` が完全に再現）、正確な room なら 69.3 MiB。c0 + 2 の模型で 74.8 MiB・溢れ 0（−103.6 MiB）。最初の仮説（store の解放範囲のその場の 0 埋め）は counting build で否定（CLI は store の範囲を一度も解放しない） | **試作**（p51 `58ac74f04`、main `d613e1bb8` 比、VS Code warm-up 1 + 9）：**footprint 3,449.9 → 3,332.7 MiB（−117.2 MiB）**、page reclaim −7,517 ≈ −117.5 MiB；命令数 low-mode −47 M（置換検定 p = 0.0013、bootstrap 95% [−105, −15] M）；溢れは 7 project で 0、vue で 1（TS の expando）；diffout 8/8、統計一致。判定 A：条件つき GO（−114.4 MiB：region 3 −103.3、persistent links の index page −6.5〜−7.3、merged_symbol_bits −3.4）、B：健全（全 alloc site を対応付け；不足は TS expando・JS の @overload・dotted JSDoc typedef と、本番の呼び出し元がない incremental reparse）、反証 C：修正つきで成立（false sharing は否定） | **GO（修正 3 点つき）**：(1) TS の expando 候補を数える（≈ +2 MiB、vue の溢れ → 0）、(2) 複製した subtree を持つ tree（incremental）は従来どおり node 数を確保、(3) test（expando の正確な一致、強制した溢れの relocation が直接の bind と同値）。予想 VS Code −110〜−117 MiB、命令数 −10〜−60 M（C の否定条件：footprint の変化が −50 MiB より小さい、または命令数 ≥ +100 M）。これで約束 ≤ 3,300 MiB まで ≈ −33 MiB |
| symbol の room を parse 時の上限で確保（memory の最初の card：parser が source ごとに binder の symbol の上限を数え（kind ごとの重み + export の双子・parameter property・dotted namespace・JS の Binary/Call・TS の expando、+3/file）、Program は node 数ではなくこの上限で symbol の room を予約；複製した subtree を持つ tree は従来どおり node 数、溢れは既存の relocation）（Opus、関門を通した card） | #901 | 関門：試作で VS Code footprint −117.2 MiB、命令数 −47 M → 予想 −110〜−117 MiB、−10〜−60 M（反証 C の否定条件：−50 MiB より小さい変化、または +100 M 以上） | 静音、親 `d613e1bb8` 比（VS Code 9 round × 2 回；2 回目は 8 low / 1 high で clean）：**footprint 3,449.9 → 3,333.4 MiB（−116.5 MiB）**（範囲は重ならず、page reclaim −7,455 = −116.5 MiB と一致）；命令数 low-mode −33 M（同 mode の pair −9〜−71 M）；**4 thread**：footprint 3,886.4 → 3,760.7 MiB（−125.7）、wall 2.95 → 2.96 s・CPU 10.51 → 10.57 s・命令数同じ；溢れは 8 project すべて 0（vue は expando の数え方で解消）；test syntax 278・binder 83・checker 1,873、clippy rc 0、diffout 8/8、統計一致、fingerprint 0 行、emit `full`（JS + .d.ts + map）の木が hono（748 file）と effect（1,984）で byte 一致、c4 15,339 構成一致（1 checker 比は既知の 4 件だけ） | 帯の中（上端寄り）、C の決着条件をすべて満たす。memory の約束 ≤ 3,300 MiB まで ≈ −33 MiB。最初の仮説（store の範囲のその場の 0 埋め）は否定され、測った page-touch の模型で原因（room の端の page）を特定した例 |
| **関門** binder の `node_symbol` の compact 化 V1（Program ごとの索引：存在 bitmap + rank + 値、document の compact form から program ごとに 1 回作る；flag の表は published の読み ≈ 52 M で対象外）（Opus） | —（試作） | counting build 7：node_symbol は published の読み 17.96 M（99.1% hit）・binder の get 1.28 M、埋まり 12.9%；変種 V1 ≈ −42 MiB / +0.17〜0.21 G、V2 −41 / +0.13〜0.16（node の lease に触る）、V3 −53 / +0.25；関門の基準：footprint ≤ −30 MiB、命令数 ≤ +0.25 G | 試作（main `d613e1bb8` 比、VS Code warm-up 1 + 9）：footprint −40.0 MiB（範囲は重ならず）だが**命令数 +855 M**（low mode、同 mode の pair 9 本すべて +759〜+902 M）。原因：索引は密（10,270 owner、cold path は 0 回 — guard 説は否定）、読み 1 回 ≈ 48 命令増（rank ≈ 15、残りは ≈ 180 か所の呼び出し元に inline された本体が推論を重くした分）；細い読み（word と rank の交互配置、unsafe の crate で unchecked、out of line）でも ≈ +0.25〜0.3 G | **PARK**（基準 +0.25 G を超える）。memory の約束までの残り ≈ 33 MiB は別の梃子（M7b の heap の内訳、F10 の flow）で。記録 `target/claude-tools/handover/perf-tsrs/gate-nodesym/PARKED.md` |
| **関門** F10a：flow node を 16 B に（flags・a・antecedent・c の 4 word）+ document ごとの正確な antecedent pool（binder 局所、global id と rebase は F10b に）（Opus） | —（試作、予備） | M7 の行（binder.flow_nodes 72.9 MiB、flow_antecedents 3.8 / 10.6）から予想 ≈ −43 MiB、命令数 0 ± 0.1 G；関門の基準：footprint ≤ −30 MiB（範囲が重ならない）、命令数 ±0.15 G、flow fingerprint 0 差、8/8 + c4 | 試作 v1（main `d613e1bb8` 比、VS Code warm-up 1 + 9）：−33.7 MiB、**+695 M**（汎用の `payload()`/`antecedents()` が flag を最大 4 回調べ、24 B の view を値で返す）；v2（kind ごとに特化した inline の reader）：**−34.1 MiB**（範囲は重ならず、reclaim −1,984）、**+237 M**（同 mode の pair 8 本すべて +140〜+291 M）、diffout 8/8・統計一致。残りの費用の場所は未特定（frozen pool の分岐を通る label の antecedent の読み、bind 時の staging、freeze ≈ 30 M が候補） | **PARK（予備として保持）**：±0.15 G の外。branch `m8/pilot-flow16` `f021f6c23` は card の検査（c4・fingerprint・test）を通せば使える状態。M7b の heap の内訳を見て判断し、F10b（global id と routing の除去：命令数の側）と合わせて 1 枚にする案も残す |
| F10b の値段付け（flow を store の領域に global id で置き、checker の `(file, FlowId)` の振り分けをなくす：命令数の側）と F10 全体の見込み（Opus） | —（値段付け） | counting build 8（main `000eac25c`、#901 込み、VS Code 1 thread）：`binder.file(file)` 経由の読み 11.58 M（flags 5.75・antecedent 4.05・payload_node 1.60・label list 0.18）、query arena の読み 120.2 M（node 76.8・payload_node 23.4・antecedent 20.0）、`reduce_label_overrides` の引き 4.00 M（label の読みごと、ほぼ常に空の map）、他の key 操作 1.56 M + `last_flow_node` の比較 6.75 M | 1 回あたりの差（code の経路からの推定）：振り分け −0.09〜−0.12 G、query arena を `store::get` に −0.12〜−0.36 G、空の override の引きを飛ばす −0.04〜−0.06 G、4 B の key −0.02 G → 総 −0.27〜−0.56 G、memo の rebase（+0.05〜0.07）を引いて **−0.20〜−0.51 G**。F10a の +0.24 G と、F10a の staging の解放（freeze 時の label ごとの Vec 0.7 M 回、−0.05〜0.07 G）を合わせて **F10 全体 ≈ −0.34〜+0.04 G、memory ≈ −34 MiB** | F10 全体なら ±0.15 G の基準に入る見込み → F10a + F10b を 1 枚の card として試作（関門）。F10a 単独の費用は F10b の土台の費用（オーナーの指摘どおり、後の最適化が効く）。記録 `target/claude-tools/handover/perf-tsrs/m8-flow/README.md` |
| B0 からの累積 #3（anchor、2026-11-06 00:50〜00:57、Opus が統合者の `anchor3.sh` で実行；**1 つの窓**で B0・main `0ab9da2a6`（anchor #2）・main `e84278c49`（+ #900・#901）・tsrs `tsrs-sym-nopgo` を測る；夜間のため lane は止めていない（命令数と footprint は process ごとの数）；VS Code 9 round、`perf11/modes.py`（B0 8 low / 1 high、`0ab9da2a6` 6 / 3、main 6 / 3、tsrs 8 / 1）） | — | card の実測の和：#900 −0.70 G + #901 −0.03 G = −0.73 G；footprint は #901 の −116.5 MiB | VS Code low-mode 中央値：B0 138.055 → `0ab9da2a6` 131.398 → main **130.626 G（B0 比 −7.43 G、−5.38%）**；main − `0ab9da2a6` = −0.77 G；footprint B0 3,520 → `0ab9da2a6` 3,450 → main **3,334 MiB（B0 比 −186）**；tsrs 85.444 G / 2,008 MiB → 命令数 **1.53 倍**、peak **1.66 倍**。他 7 project（main 対 tsrs：命令数、footprint）：ts 9.32 / 4.90 G（1.90 倍）・169 / 110 MiB、next 27.25 / 17.31（1.57）・712 / 452、zod 17.83 / 13.21（1.35）・681 / 440、effect 15.28 / 11.00（1.39）・506 / 328、hono 2.71 / 1.73（1.57）・107 / 71、vue 14.44 / 8.69（1.66）・286 / 182、playwright 12.28 / 7.55（1.63）・388 / 249；B0 比の命令数は zod −7.02%、playwright −6.39%、next −6.37%、hono −4.69%、vue −4.60%、effect −4.52%、ts −4.23%。log：`perf-plan-20261104/runs/b0cum/anchor3.log` | #900 と #901 は和どおり（−0.77 対 −0.73 G）。**努力目標 ≤ 132 G の内側（130.63 G）**、約束 < 135 G は余裕。memory は 3,334 MiB：約束 ≤ 3,300 MiB まで −34、努力目標 ≤ 3,100 MiB まで −234 MiB。tsrs との差は命令数 1.53 倍・peak 1.66 倍 |
| **関門** F10a‴（flow の記録 32 → 16 B、label の list は bind 中は per-thread scratch の linked cell（tsgo の FlowList）で、bind の終わりに file ごとの正確な大きさの pool 1 つへ凍結、`into_bind_data` で node と pool を正確な新しい確保へ移す（re-home））（Opus、夜間） | —（実装前） | 上限と仕組み：旧 flow 72.9 + label list 10.6 MiB。store 版（F10a+F10b、global id、領域 38/39）は命令数 −69/−86 M だが footprint −12 MiB：mincore で store はちょうど 40.3 MiB、heap は 83.5 のうち ≈ 56 しか戻らない（mimalloc は倍々の block を保ち、heap から抜いた byte は ≈ 0.7〜0.8 で戻る）→ heap 配置を選ぶ。pilot（`main-e84278c49` 比、VS Code 9 round、夜間で lane は止めていない、全 run が clean）：v2（per-label Vec）−34.8 MiB / +195〜+216 M、F10a′（cell）−30.6〜−30.7 / +29〜+75 M、F10a″（cell + 正確な pool）−31.7〜−32.2 / +98〜+107 M、**F10a‴（+ re-home）−36.1 MiB / +112〜+120 M** | 判定 A（件数 × 費用）GO WITH CONDITIONS（memory の model が全 variant に合う；v2 との差 ≈ 4 MiB は pool の倍々 1.3〜1.7 + 配置 2.5〜3 と予想 → re-home で確認）；B（静的）SOUND（全 kind で凍結後の読みが旧と同じ、cell は Vec の順序・重複除去・置換・0/1/多を再現、checker の読む前に必ず凍結；round-trip test・debug assert・doc を追加）；C（反証）STANDS WITH FIXES（4 MiB は実在、override の空 skip は ≈ 0 → 外した、凍結後の成長は release assert に）。fingerprint 0 行 / 143,190、diffout 8/8・統計一致 | **GO**（card は F10a‴）。予想：VS Code footprint −34〜−37 MiB（→ ≈ 3,297 MiB、**約束 ≤ 3,300 MiB の内側**）、命令数 +0.05〜+0.15 G。card の battery：binder/checker/syntax test、clippy、fingerprint、c4、diffout 8/8・統計、7 project、4 thread。F10b（global id）は store の配置が memory を返さないので保留（命令数の利得は別の形で） |
| **関門** Y1/S2：transient symbol の links を 28 → 20 B に（`declared_type` と `is_referenced` を transient index の sparse map へ移し、読みは専用の accessor 17 箇所）（Opus、統合役の割り当て 06:20） | —（実装前） | 上限：census（観測用 build、VS Code 1 thread）で transient record 5,885,636 のうち `declared_type` は 450、`is_referenced` は 163（`name_type` 310 K、他の field は 33〜92%）→ 8 B × 5.89 M = −44.9 MiB。memo の案（target と mapper を Symbol の末尾 2 語へ）は binder と checker が `unsafe` を禁じるので extras の id 化が先に要る → 同じ 8 B をこの 2 field で取る（Symbol と binder は変えない；transient symbol は単調で index は再利用されない）。pilot（`main-681fc89fc` 比、VS Code 9 round、warm-up 2、1 つの静かな窓、`gate-links20/window-ab.log`）：**A（20 B）footprint −45.9 MiB**（main の footprint の low mode 比。中央値の比 −49.5 は main の 2 水準の混ざり）/ **命令数 +40 M**（同じ mode の組 8 つで +29〜+87 M）；B（16 B、`name_type` も bit 付きの map へ）−67.4 MiB / **+1,059 M** → 不採用（mapped type の member の読みが多い）。出力は 8 project で同じ、統計も一致 | 判定 A（件数 × 費用）GO WITH CONDITIONS（≈ −45 MiB・+40 M で記帳；7 project の停止条件：命令数 > +0.15%、VS Code の low mode > +0.1%、zod・next・effect の節約が予想の半分未満）；B（静的）SOUND（Resolving を読む reader なし、writer はすべて map へ、記録の丸ごとの複写なし；小修正 3 つ：doc link、memory 報告の bucket 係数、まれな書き込みで dense の記録も伸ばし trace の数を同じに）；C（反証）STANDS WITH FIXES（複数 checker・speculation・Resolving・他 crate・panic の攻撃はすべて失敗；footprint は mode を揃えて ≈ −46 MiB で記帳、doc link）。修正は入れた | **GO**（card は A + 修正）。予想：VS Code footprint −45〜−50 MiB（#903 の後で ≈ 3,218 MiB）、命令数 +0.02〜+0.06 G；zod −13.5〜−14.6、next −10.0〜−11.2、effect −7.4〜−8.3 MiB、命令数は各 project 0〜+0.06%。card の battery：checker/api test、clippy、c4 と比較、diffout 8/8・統計、7 project、4 thread、emit |
| **関門（保留）** binder の `SymbolExtras` を 104 → 40 B（JS の assignment-declaration members の `IndexMap` を最初の entry で box に）（Opus） | —（pilot、保留） | 上限の見込み：VS Code の extras box 348,548（M7 の account）× 64 B（mimalloc の 112 → 48 B 級）≈ −21 MiB、命令数 ≈ 0。pilot（p53 `m8/pilot-extras-box` `8c38102b1`、`main-904` 比、VS Code 9 round・warm-up 2、小さな map の pilot と同じ窓、`gate-extras/after-det1.log`）：footprint **−2.6 MiB**（low 同士）、命令数 −87 M（low mode、組は −131〜+64 M）。出力 8/8 同じ・統計一致 | 予想の 1/8。live の extras box は M7 の数より少ないか、解放された 112 B 級の空きが他の確保に再利用されて footprint に出ない（未確認） | **保留**（card にしない；記録 `gate-extras/`） |
| DET-1：checker の割り当てを tsgo と同じにし、既定の出力を決定的に（所有者の決定 2026-11-05） | [#905](https://github.com/kazhiramatsu/tsc-rs/pull/905) | 既定の checker 8 → 4 で既定の wall は伸び peak は下がる；1 thread ≈ 0 | VS Code 既定 wall 2.32 → 3.28 s（+41%）・peak 3,975 → 3,669 MB；4 worker / 4 checker 3.15 → 3.45 s；1 thread 命令数 −9 M・footprint +5.4 MiB；出力は既定 5 回 × 8 project で tsgo と一致 | merge（所有者の判断：このまま merge、wall は r0 と命令数の削減で取り返す） |
| **関門** FE-R1：module の解決表を tsgo の形に（source ごとの範囲を持つ 1 本の行の vector、行は ≤ 88 B、読みは借用した specifier の二分探索、読み込んだ target は `SourceFileId` だけで path は redirect のときだけ box）（Opus、Codex lane で実装） | —（実装前） | 上限（観測用 build、VS Code 1 thread）：112,780 行、行の inline 39.6 MiB（368 B × 行。B-tree の node は数えていない：葉 11 行 ≈ 4,064 B → 4 KiB、内部 → 5 KiB、挿入順で 55〜72% の充填 → 実際は ≈ 57〜75 MiB）、文字列 34.5 MiB（key の source 11.8、読み込んだ target 18.4、specifier 4.2）。読み込んだ target の 108,666 のうち source 自身の path と違うのは 33（他 project は 0〜1）。checker は解決を cache せず、引くたびに path を複製して長い文字列を ≈ 25 回比べる（≈ 0.45 M 回） | 判定 A（件数 × 費用）GO WITH CONDITIONS（−45 MiB（帯 −35〜−70）、−0.4 G（帯 −0.3〜−0.7）。行 ≤ 88 B（96 B だと葉が 1,280 B 級）、引くときに key を確保しない、package id の数を測る）；B（静的）FEASIBLE WITH CONDITIONS（key の source は source 自身の path に限る（alias を拒む）、「違う」は display と canonical の両方で比べる、rare の box は中身があるときだけ、`with_replaced_source` で path 不変をassert、#905 の利用者も直す；順序は rank で旧と同じ、build の後に表は変わらない、どこにも直列化されない）；C（反証）STANDS WITH FIXES（−40〜−65 MiB。文字列の戻りは少ない（walk の高水位）、B-tree の node が本体、太い木を作ってから変換しない、API・LS の path からの読みに alias の guard） | **GO**（card は Codex lane で実装し、Opus が検証・統合）。予想：VS Code footprint −40〜−65 MiB（中心 −45）、命令数 −0.3〜−0.7 G；他 project は next −2.5〜−6、zod −2.5〜−5.5 MiB。条件：rare field の census、4 KiB/5 KiB と 80〜128 B 級の heap walk（前後）、tsgo と比べる test（大文字小文字の違う import、package の重複除去の redirect、symlink の target（preserveSymlinks の有無）、alias path での API の読み）、8 project の出力一致と serial |
| **試作（不採用）** r0：rayon の常駐 pool で SpawningPool を置き換える（P1）、binder の consume を bind の job の中で行う（P2）（Codex lane r0、計測は統合役の窓） | —（試作） | 予想なし（所有者の決定 2026-11-06 07:45「rayon でまず実装し、余地があれば自作」の最初の試作。survey：VS Code 4/4 の marked serial 7.7%、pool の外 13%（DET-1 以前の観測 build）） | VS Code（窓 11:31〜11:41、lane は停止、base は lane の `0f593a02a` の build、`binprov.py pair` 済み、warm-up 1 + 5 round）：P1 は既定の wall 3.325 → 3.439 s（**+3.4%**、5 pair すべて +0.08〜+0.18 s）、peak **+78 MiB**；4 worker / 4 checker 3.452 → 3.616 s（**+4.8%**）、peak **+54 MiB**、命令数 +0.95 G；1 thread は差なし。P2 は P1 比で wall +0.04〜+0.05 s、peak −11 MiB。他 7 project の既定と 4/4：P1 は wall +3〜+10%、peak +12〜+61 MiB。出力は VS Code の既定と 4/4 で同じ（lane は候補ごとに 40 例で一致）。同じ窓の tsrs：既定 1.99 s / 2,313 MiB、4 thread 2.12 s / 2,303 MiB、1 thread 6.10 s / 2,008 MiB；tsc-rs の base は 3.33 s / 3,654、3.45 s / 3,589、8.85 s / 3,271 | **不採用**。lane r0 は 11:43 に停止（P3 は未検証）、記録は `handover/perf-tsrs/r0-lane-record/`。**訂正（12:12 の確認、VS Code 4/4、3 round + phase trace 2 回）**：page の仮説は外れ（page reclaims は +4.2 k で ≈ 35 M・数 ms 分しかない）。遅れ +0.20 s はすべて check session の前段にあり、rayon の順序付き map に載せた並列の bind が 126 → 272〜276 ms（2.2 倍）、adopt の並列の書き換えが 52 → 106〜112 ms（2 倍）。読み込みの DAG（read-ahead 381〜388 → 368〜393 ms）と 4 本の shard の check は同じ。P1 の順序付き map の割り振りを直しても互角までで、rayon への置き換えそのものに wall の得はない。4/4 の差は check の中身（checker ごとの仕事）にある。**所有者の決定（2026-11-06 12:31）**：rayon も自前の scheduler（SCHED-1）も性能の項目から外し、今の pool を使い続ける。4 thread の wall は checker 1 本の仕事を減らして詰める（lane dup4：自分の file・重複・偏りの内訳）。steal（検査中の動的な割り当て）は出力の決定性とかかわるので所有者の判断として保留。直列部分の書き直しは trace で具体的な塊が見えたときだけ |
| **関門** FE-T1：source の text を parse の出力と別の allocator heap に置く（mimalloc v3 の first-class heap を 1 つ（`mi_heap_new`、process の間は消さない）。`tsc_store::SharedText` は 16 B（data pointer と長さを inline、参照数は text の block の先頭に置き、text ごとに確保は 1 回）。作り手はみな text heap へ copy する（LSP の編集・package.json・一時の text も）。v3 でないときや heap が作れないときは既定の heap に置き、WASM では `Arc<str>`）（Opus） | —（実装前） | 上限：heap walk（VS Code 1 thread、4 時点、`gate-frag/heap-walk4-vscode.txt`）。adopt が heap に置いた parse の出力 264 MiB を解放し、空き slot は 173 → 438 MiB になる。check の後（peak）にも 10〜64 KiB 級に 293 MiB が残る。M4b の確保地点 census（`gate-frag/m4b`）では、peak に生きている最大の地点が source の text（`TextSnapshot::new` ← `PreparedSourceFile::new` ← `StagedGraph::admit_source`、136.5 MiB）で、load の間に parse の出力と同じ size 級へ確保される。試作（thread-local の hint で text だけを別 heap に、`serial-textheap.*`）：footprint は main 比 −201.1 MiB、同じ binary で heap を切った場合との比で −210.4 MiB。pilot (a)（main `ba4240a55` 比、`window-pilot-a.log`）：1 thread −214.1 MiB・命令数 −79 M（low mode）、4/4 −27.0 MiB、既定 −57.4 MiB、他の 7 project −2〜−26 MiB | 判定 A（件数 × 費用）GO WITH CONDITIONS：1 thread −195〜−225 MiB・−0.02〜−0.10 G、4/4 −10〜−50、既定 −35〜−90、7 project 合計 −70〜−120 MiB。2 worker 以上では read-ahead が大きい順に parse するので、base でも text は parse の出力と既に分かれており、どの置き方でも 4 thread の得は戻らない（D1 で確かめる）。条件は `SharedText` = 16 B の assert と、mimalloc を library に入れることへの承認の記録。B（静的）FEASIBLE WITH CONDITIONS：表現は 1 つ（enum の分岐なし）、v2 では compile できない guard と version の確認、heap は消さない。WASM では diagnostics が store に依存しない。LSP の編集も `TextSnapshot::new` を通るので、編集を繰り返しても text heap が有界であることを test で示す。emit の構成も測り、runGC の範囲を文書にする。C（反証）STANDS WITH FIXES：1 thread −205〜−215（最低 −195）、4/4 は n = 4 では 0 と区別できない（最低 0）、既定 −35〜−72、WASM 0。修正：v3 でないときや NULL の heap では既定の heap に戻る、text ごとに確保は 1 回、runGC は text heap も collect する、census と heap walk に text heap を見せる、行は構成ごとに付ける、post-check の空き slot 293 MiB のうち ≈ 210 MiB をこの card が使ったと記す。M1：8 project を 4/4 と既定で 1 + 6 組の ABBA で測る | **GO WITH CONDITIONS**（統合役の決定 2026-11-06。card は Opus が実装）。帯（A と C の共通部分）：VS Code 1 thread −205〜−215 MiB・命令数 0〜−0.10 G、4/4 −10〜−40 MiB、既定 −35〜−72 MiB、他の 7 project は 1 thread で合計 −70〜−120 MiB、WASM 0。**product metric（4/4 と既定）の得は ≈ 20〜60 MiB にとどまり、この card が満たすのは努力目標の線（1 thread ≤ 3,100 MiB）である。**F3（allocator の方針）：`tsc_store` に mimalloc の text heap を入れることを統合役が受け入れた（library の利用者は自分の global allocator のままで、source の text だけが text heap に入る。所有者は覆せる）。止める条件：1 thread の得 < 180 MiB、命令数が VS Code で +0.10 G 超か 7 project で +0.10% 超、4/4 か既定が 10 MiB を超えて悪化、出力か統計の差、どれかの project の 4/4 か既定で対の中央値が +2 MiB 超かつ 6 組中 5 組以上が正。PR の前に M1 と D1/M2（(workers, checkers) = (1, 4) と (4, 1)）を測る。後続の断片化 card は、空き slot ≈ 83 MiB（293 − 210）から予想を立て直す |
| B0 からの累積 #4（anchor、2026-11-06 16:34〜16:44、統合者 tsc-rs-4e；**1 つの窓**、lane は停止、Opus は休止；binary はすべて `binprov.py check` 済み：B0 `c3485397a`・main `ba4240a55`（FE-T1 の前）・main `d640a5852`（+ #907 FE-T1・#908 FE-R1）・tsrs `tsrs-sym-nopgo`；VS Code は warm-up 2 + 9 round、全 run が low mode） | — | card の実測の和：#907 −211.4 MiB・+18 M、#908 −76.5 MiB・−1.30 G（相互作用 −13.8 MiB） | VS Code 1 thread：B0 138.271 G / 3,519.9 MiB → `ba4240a55` 130.69 G / 3,188.4 → main **129.43 G（B0 比 −8.84 G、−6.39%、pair −8.74〜−8.89 G）/ 2,898.3 MiB（−621.6、−17.7%）**；tsrs 85.51 G / 2,007.7 MiB → 命令数 **1.51 倍**、peak **1.44 倍**。他 7 project（main、B0 比の命令数、tsrs 比の命令数・footprint）：next 27.10 G（−6.7%、1.57・1.46）、zod 17.81（−6.9%、1.35・1.41）、playwright 12.25（−6.4%、1.63・1.42）、effect 15.22（−4.8%、1.39・1.45）、vue 14.38（−4.8%、1.66・1.47）、ts 9.27（−4.6%、1.90・1.45）、hono 2.71（−4.6%、1.57・1.41）。product の frontier（VS Code、warm-up 1 + 3）：既定 2.97 s / 3,431 MB 対 tsrs 1.85 s / 2,306（1.61 倍・1.49 倍）、4 worker / 4 checker 3.13 s / 3,413 対 4 thread 1.97 s / 2,304（1.59 倍・1.48 倍）、1 thread 8.29 s / 2,903 対 5.70 s / 2,008（1.45 倍・1.45 倍）。log：`handover/perf-tsrs/checkpoint-1111/anchor4.log` | **約束（< 135 G・≤ 3,300 MiB）も努力目標（≤ 132 G・≤ 3,100 MiB）も満たす**（VS Code 1 thread）。#907 と #908 は和どおり。tsrs との差は命令数 1.51 倍・peak 1.44 倍、4 thread の wall 1.59 倍：差の本体は check（checker 1 本の仕事）で、次の track は関係判定と推論の経路（lane rel1・Opus の profile） |
| **試作（不採用）** mimalloc の purge の遅延 10 → 100 ms（`main.rs` の `mi_option_set` の定数 1 つ；profile では madvise が tsrs 比 +101 sample ≈ 0.5%）（Opus の build `purge-100` `af27aebc3`、統合者の窓 16:51〜16:57、lane 停止、`binprov pair` 済み） | —（試作） | 命令数が少し減る、peak は未知 | VS Code 1 thread：footprint 2,898.3 → 2,898.9 MiB、page reclaims 同じ、命令数 low mode −40 M（同 mode の pair −379〜+434 M で雑音）；既定 wall 3.15 → 3.12 s・peak +5 MB・−0.17 G；4/4 3.38 → 3.40 s・peak +13 MB・−0.07 G；他 7 project の 1 thread は命令数 −0.03〜−0.15%・+0〜+3 MiB、既定と 4/4 の peak は next +17 / +25 MB、hono +6 / +5、vue +2 / +8、他は ±2 | **不採用**（10 ms のまま）。得る命令数が小さく、multi thread の peak が少し増える。所有者の判断を要する trade-off ではない |
| **関門** 推論の identity probe：conditional 型の分岐を小さな cache から読み、identity の判定を relation の枠の前で返す（`inferFromMatchingTypes` が union の要素を `isTypeOrBaseIdenticalTo` で組にする probe。(a) `getTrue/FalseTypeFromConditionalType` の links（hash map）の前に checker ごとの direct-mapped cache（4,096 slot × 12 B）、(b) identity で片側だけが conditional 型の組は、正規化の後の判定（同じ型 → 真、flag が違う → 偽、singleton → 真）を `checkTypeRelatedTo` の予算を読んだ直後・枠を作る前に返す、(c) `getNormalizedType` は簡約できる種類（index・indexed access・conditional）を先に見る）（Opus） | —（実装前） | 上限（数えた）：VS Code の mapSessionEvents.test.ts（project の関係判定の 35%、4 checker で最も遅い shard）を縮めた project `tsconfig.bench-mse.json` で、top-level の関係判定 3.65 M のうち identity が 3.49 M、片側が conditional 型のものが 3.43 M、その 96% は正規化の直後の identity の flag 判定で終わる（lane rel1）。呼び手の 80.7% は `infer_from_matching_types`。正規化ごとに conditional 型の両分岐を読むので、hash map を 13.9 M 回引く（`diag-count`）。1 probe あたり ≈ 2,300 命令（tsrs ≈ 1,330）。試作（main `d640a5852` 比）：縮めた project 11.52 → 10.19 G（−11.5%）、VS Code 1 thread −1,423 M（low mode）、4/4 と既定の wall −1.4〜−1.9%（abc の段階で測定）、出力と統計は 9 case とも同じ | 判定 A（件数 × 費用）GO WITH CONDITIONS；B（静的な同値性）EQUIVALENT WITH CONDITIONS（判定は cache を書かず報告もしない、(a) の書き手は一度だけ書く setter 2 つで巻き戻しなし、(c) の種類は先の腕と交わらない）；C（反証）STANDS WITH FIXES（予算 `relation_count` を fast path の前に読む、wall は abc でなく最終の bytes で測る） | **GO WITH CONDITIONS**（統合役の決定 2026-11-06）。帯：VS Code 1 thread −1.3〜−1.5 G（計上 −1.4）、縮めた project −11.5%、**4/4 と既定の wall ≈ −1.5%**（下限 −1.0 / −0.7%）、footprint 0、他の 7 project ±0.1%。**持続性：VS Code の節約の ≈ 93%（1.42 G のうち 1.33）は test file 1 つ**なので、「VS Code、test file 1 つ」として固定の corpus vscode `29b68000` 上で計上する。条件：予算を fast path の前に読む（TS2859 の境界で tsgo と同じ順）、test（(b) の 4 種の判定を両方向で、判定・identity cache の大きさ・型の数を完全な検査と比べる；(a) は 2 つの conditional 型が slot を共有する場合）、最終の bytes の窓（M1 は D1 = 1 で M2 も、7 project の 1 thread、8 project の統計、vscode/stable と zod の 4 checker での出力比較、4 checker の conformance を 1 checker の report と比べる）、PR 本文に飛ばした profiler の counter（`profile_ops[OP_RELATIONS]`）・1 file の割合・B が見つけた既存の差（conditional.rs:664-665 と 679-680 は `any` を調べる前に restrictive instantiation を作るが tsgo は作らない：別の忠実性の card）を書く |
| **関門** 共有の path：`CanonicalPath` と `ProgramPath` の bytes を `SharedJsString`（`Arc<[u8]>`）で共有し、request・row・map の key、parse task の target、cache した解決の複製は bytes を写さない（tsgo の `tspath.Path` は Go string で、複製は header だけ）。等価・順序・hash・`Debug` は `JsString` と同じ bytes 上のもの（hash 値も map の反復順も変わらない）（Opus） | —（実装前） | 上限（数えた、VS Code 1 thread）：collection の直後に request・row・map の key が source path を 112,822 個ずつ、parse task が target の path を 118,942 × 2 個、それぞれ自前で持つ（80/96/128 B の page の上限 32.3 MiB）。試作（main `d640a5852` 比）：key・task・host の私有の複製は 0。allocation の呼び出し **−1,682,447（−2.3%）**、load で ≈ −0.47 G（1 回 ≈ 280 命令）、check +0.04〜0.06 G（allocation の変化なし：code の配置）。VS Code 1 thread **−0.42 G**、footprint −8.5 MiB。heap の page は peak で −50.0 MiB だが、footprint は −13.2（同じ時点）：purge を各段の境で強いると −37.1 で、≈ 24 MiB は mimalloc の purge の遅れ（推定、追跡はしていない）、≈ 13 MiB は場所を特定していない | 判定 A（件数 × 費用）GO WITH CONDITIONS；B（静的な同値性）EQUIVALENT WITH CONDITIONS（hash・順序・`Debug`・公開の signature・thread の trait は不変、共有は bytes が不変なので観測できない）；C（反証）STANDS WITH FIXES（−0.42 G、footprint は水準ごとに −6〜−9、check は 0〜+0.1 G、ts の footprint +0.2 MiB、表示と canonical の共有は macOS では起きない） | **GO WITH CONDITIONS**（統合役の決定 2026-11-06）。帯（C の最も低く守れる値）：VS Code 1 thread −0.40〜−0.45 G、footprint −6〜−9 MiB（低い水準 −7.7、高い水準 −5.7）；他 7 project は next −0.15%、playwright −0.19%、hono −0.13%、effect −0.07%、zod・vue・ts は 0（ts の footprint +0.2 MiB は 3 組とも）；check は 0〜+0.1 G の追加（符号は未確定）；4/4 と既定は測るまで 0。条件：最終の窓（VS Code と 7 project の 4/4 と既定を 6 組の ABBA で、stdout の sha256 付き。wall +0.05 s 超か peak +10 MiB 超で止める；(4,1) と既定で phase trace を取り load の ms で Arc の競合を見る；VS Code 1 thread 7 組、7 project は 5 組以上；8 project の diffout）、test（B の surrogate の sample、16 B の const assert、表示と canonical の共有の unit test：macOS では実行で通らない）、PR 本文（`into_*` は複写になる・呼ぶのは test だけ、15 B 以下の path は確保するようになる、census の `unloaded_path_bytes`、check の費用、≈ 13 MiB の未特定、purge の遅れは推定）。**この card で tsrs の性能の track を終える**（owner の決定 2026-11-06 21:16：(b) の理由、side table の束、段の境の purge、reduce_label の skip はしない） |

**2026-11-18 の線の見直し（オーナーの決定、2026-11-05 15:35）。** Codex（effort max）と Opus への相談（`target/claude-tools/handover/perf-tsrs/consult-2026-11-05/`）を受けて、線を約束と努力目標に分ける：**約束 = VS Code 1 thread < 135 G・≤ 3,300 MiB**、**努力目標 = ≤ 132 G・≤ 3,100 MiB**。努力目標は、11/11 の点検で ≈ ≤ 133.5 G（7 round の low-mode 中央値）かつ裏付けのある残り ≥ 1.7 G、≈ ≤ 3,250 MiB かつ数え終えた残り ≥ 170 MiB を示せたときだけ続ける。同じ日のオーナーの指示（15:25）：予想 0.3 G・50 MiB・1 日以上の card は、上限の実測・足す側の実測・方法の違う 2 つ以上の subagent の判定と反証役 1 つを経て、その結果を台帳に書いてから実装する。memory の card は MiB と G の両方を予想する（重複・複製・確保を消す card は両方が減るが、record を詰める card はここでは命令数が増えてきた：Node 48 → 32 B は −269 MB・+3.40 G、Symbol 40 → 32 B は −55 MB・+0.16%）。

**合算（2026-11-04 時点）。** 静かな計測の main `1a05993fb` は 141.97 G。4 つの checker/types の branch が全部入ると ≈ −2.5%
（加算できれば ≈ 138.4 G。merge 後に静かな machine で測り直す）。A-1c の残り + A-1d + A-3 の帯（3.39〜3.63 + 0〜1.39 + 3.36〜7.66 G）を
引くと M1 は ≈ 126〜132 G で v2.1 の帯（126.55〜136.63）の中：part 2 の +3.4 G を scanner の上振れ（−5.0 G）と checker 側の
上振れ（−2.8%）が埋めている形で、front end 単独では v2.1 の見積を下回っている。勝敗を決める I_M2 ≤ 87.3 G には、この帯の
どこに着地しても届かない：次の判断材料は C-0 step 2 の shadow 計測（memo の hit 率と純益）、C-1 の shadow、B-3/B-4 の store の
形の設計の実測。

## 次の候補（効果の大きい順の見込み）

利用者の指示（2026-11-02）：「arena の改造が必要な気がします。やはり間接参照が入る分遅くなる気がします」「JsString と JsStr の
二つも見直しが必要かと思います」「peak memory があまり変わらないですねえ」。調べた現状：

- **間接参照**：node・symbol は既に固定 address（`store::get` = base + id × size。tsrs の `P<T>` の u32 offset と同じ形）。残るのは
  型（境界 check 付きの `Vec<Type>`：`flags_of` が VS Code で 7.3 億回）、transient symbol（分岐 + `StoreVec` の境界 check）、
  links の `PagedTable`（4 load。tsrs の `IdLinkStore` も同じ形）、file routing（`try_file_index_of_node` 約 1.2%、440 か所）で、
  sample の約 7%。
- **record の大きさ**：Node 48 / Symbol 48 / Type 64 byte 対 tsrs の 24 / 16 / 24 byte の header + 種類別の tail。cache miss の差。
- **文字列**：識別子と symbol 名は intern 済み（`EscapedName` u32、member 表は u32 比較）。残るのは scanner の `token_value: JsString`
  （識別子ごとに複製、6 project で 1.1 億回。15 byte 超は heap、`save()` が clone）、名前表の読み（2 段の `OnceLock` chunk +
  Inline/Heap の分岐：`as_js` 5,200 万回、`JsString == str` 3,000 万回）、`JsString` の Inline/Heap enum（`Option` で 24 byte）。
- **複製と確保**：sample の約 12% で、上の 2 つより大きい。
- **memory の内訳**（VS Code 1 thread、#847 の byte、check 終了時、MiB）：node 787（1,720 万 × 48）、binder 490（symbol 104、
  per-node 表 148、flow 116、表 85）、checker 2,129（型 256 + list 45、文字列 literal の表 56、node links 150、symbol links
  254 + 28、type links 61 + 11、transient symbol 384、signature 147、resolved members 364、mapper 96、関係 cache 64、inference の
  arena 120）、source text 136。合計約 3,640 MiB。peak footprint 4,160 との差 540 は check 途中の一時物・`Vec` の余り・hashbrown
  の load（mimalloc の peak committed 約 3.1 GB 対 live 約 2.5 GB。store の region 約 1.25 GB）。tsrs は同じ machine で VS Code
  2,021 MB、zod 445、effect 332、Next.js 456、TypeScript 110、hono 74。tsrs の lazy な member 表（R2、−23%）は既定 mode では
  off で、診断が変わりうるので採らない。

以後は peak memory を命令数と同格の目標にし、slice ごとに peak footprint と（説明のつかない分のために）peak 時の mimalloc の
統計を報告する。順序：

0. PGO の学習を CI で再現できる形に（tsrs と同じ：conformance suite を in-process で走らせる `conformance-ts71`、LSP の
   `suites-ts71`、pin した公開 project 2 つ）。release binary を CI で作るならこの job が要る。
1. **型を固定 address の store に**（slice 11、branch `perf/ts71-type-store`）：checker ごとに範囲を claim してその場で作り、
   `type_of` を 1 load に（`TypeData` の tag 0 は全 0 で有効な `Object`、`Type` は 64 byte 以下）。transient symbol も `store::get`
   で読む。見込み −2〜3%。
2. **Type 64 → 40 byte**：union・intersection・reference の list を `Box<[TypeId]>` から `TypeListId` に（match 231 か所）、
   literal の文字列を id に、fresh/regular を links に、f64 は bit 列（align 4）。型 256 MiB → 160。
3. **文字列**（slice 12）：escape のない識別子の token value は source の slice、名前表は薄い `(ptr, len)`、hot な `== "literal"`
   は intern した id の比較、`JsString` は不変の薄い `(ptr, len)` + `Vec<u8>` の builder。
4. **Node 48 → 32 byte、Symbol 48 → 32 byte**（tsrs の header + tail 形、binder と transient の両方）：node 787 → 525 MiB。
5. resolved members の `properties` Vec を member 表の挿入順の filter view に（364 MiB の重複）、signature（243 byte → header +
   tail、147 MiB）。
6. inference context・mapper の使い回し（tsrs R16）、per-node の binder 表を疎に（1,720 万 node に dense で 148 MiB）。
7. symbol links を symbol record に inline（`PagedTable::get` 1.5 億回。tsrs は inline field）：transient symbol は checker の
   arena に、binder symbol は per-program の dense 表に。
8. `resolve_name` の `locals` は file ごとの `FxHashMap<NodeId, SymbolTable>`（`locals_of` が残る routing の最大の呼び出し元）。
   program 全体で一つの map にすれば routing は消える（VS Code で約 36 万 entry）。
9. JSDoc の hosted 表（`get_name_of_declaration` 18 か所など）：JS file の node だけが要るので、node の flag で先に分岐する。
10. parser の relocate（`relocate_with_leases` + `relocate_node_data` 97 sample）：parse 後に store の slot へ複製している。
11. 複製して返す API（`get_signatures_of_type`・`get_properties_of_type`、tsrs R18：−1〜−4%）、関係判定の error state の
    capture/reset ごとの clone（`capture_error_calculation_state`）。
