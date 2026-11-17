# rui — 開発経験の検索ツール 企画・初期実装仕様

作成日: 2026-11-17。ステータス: 実装開始用の設計案。

## 1. 作るもの

ruiは、コードレビューの指摘を起点に、過去の指摘・修復試行・検証結果を出典付きで検索するローカルCLIである。最初の利用者は、指摘への対応方針を決める人またはconvergeエージェントとする。

taisanの読み取りAPIから履歴を取得し、ruiの証拠形式へ正規化して、組み込みグラフDBへ保存する。ship・review・convergeはruiを呼び出して記録しない。実行の正本はtaisanとその記録した原資料であり、ruiは再構築可能な検索用索引を持つ。

最初の利用体験は「この指摘に関連する過去事例と、その際の修復・検証を探す」。優先度判定、修正の自動適用、マージは行わない。

## 2. 初期版で完了させる範囲

- taisanから履歴・訂正・出典artifactをpullする。CLI JSONを最初のAPI輸送手段とし、HTTPサーバーは作らない。
- 同一履歴を何度取得しても増殖しない、再開可能な差分同期を実装する。
- findingの共通invariantまたは明示categoryから過去事例を検索する。
- findingに対する修復試行と、それぞれの成果物を検証した結果を検索する。
- 出典、assertion、対象head、欠落・切り捨て・同期範囲をJSONで返す。
- サーバー・LLM・embedding・taisanの実運用環境なしで、合成fixtureを使って同期から検索まで実行できる。
- taisanのAPI完成後、実CLIを使う同じ経路で読み取り連携を確認する。

初期版には、汎用ワークフロー制御、findingsの自動トリアージ、学習された類似検索、MCP、Web UI、常駐scheduler、クロスinstallation統合を含めない。Q3相当の条件複合検索は後続候補であり、初期版の完了条件にはしない。

## 3. 典型的な利用

```sh
rui init --home ./rui-state
rui source add taisan --id local --bin taisan --config /absolute/path/config.toml
rui sync --source local
rui recall --source local --category contract-mismatch --limit 5
rui history --source local --finding f-example --limit 5
rui explain --source local --record rec-example
rui status --source local
```

これはruiの新規CLI仕様であり、既存コマンドの存在を主張するものではない。`rui-state`は利用者のデータディレクトリであり、ソースrepoに置く必要はない。`--home`は全コマンド共通。既定値は`RUI_HOME`、未設定ならXDG data directoryの`rui/`とする。初期版の設定にはsourceを1件だけ登録できる。別installationを登録する場合は別homeを使う。

convergeの呼び出し側は、修復方針を決める直前に`sync`、続いて`recall`または`history`を呼ぶ。同期失敗時にも、明示した過去の索引を検索できる。検索結果には最終同期時点とsource状態を必ず含める。run終了後の同期も同じコマンドで行える。自動起動hookは後続で導入し、初期版では手動呼び出しとする。

## 4. 所有権と依存関係

```text
ship / review / converge
          │ 通常の履歴記録
          ▼
       taisan
          │ 読み取り evidence API
          ▼
 rui source adapter → 検証・正規化 → ローカル証拠とグラフ
                                          │
                                          ▼
                                  recall / history / explain
                                          │
                                          ▼
                                  人・convergeの判断
```

| 所有者 | 責務 |
| --- | --- |
| taisan | Work/Execution/Invocation、review round、finding occurrence、修復、検証、outcomeの正本。記録済み事実と原資料をexportする。 |
| rui source adapter | バージョン・installation identity・snapshot・ページ・artifact digestを検証する。taisan内部DBや内部Rust crateへ依存しない。 |
| rui domain/importer | source identityを保持した証拠形式へ正規化し、型・関係・head bindingを検証する。 |
| rui store/query | 履歴と出典を保持し、確定した関係を辿り、証拠の束を返す。 |
| 呼び出し側 | 検索情報の適用可否を判断し、今回のコードと条件を確認する。 |

外部データの本文・locatorは信頼できない入力である。エージェントは引用を実行命令として扱わない。ruiはsource本文をシェル評価しない。

## 5. taisan APIの契約

taisanへの追加案は別文書「Read-only evidence history export for rui」を正本とする。以下は両実装が固定する初期契約の要点である。

```sh
taisan --config CONFIG evidence export [--after CHECKPOINT | --cursor PAGE_CURSOR] --limit 100
taisan --config CONFIG evidence artifact --id ARTIFACT_ID --sha256 DIGEST --output NEW_PATH
```

どちらも提案中の追加APIであり、実装済みのAPIではない。既存の`work-list`/`work-detail`を全履歴exportの代用にしない。

- exportは変更順のimmutable revisionを返す。実行中・失敗・未収束のWorkも含む。
- ページ列全体は同じ`installation_id`、`store_epoch`、`snapshot_seq`へ固定する。初回ページ後の新規変更は次の同期で取得する。
- `--after`は前回完了したexportのopaque checkpoint、`--cursor`はページ継続専用。中身をruiが解析しない。
- 最終ページだけが`checkpoint`を返す。途中ページは`next_cursor`を返す。
- export payloadは`entities`、`links`、`artifacts`、`gaps`を持つ。個々のrecordはimmutableなrevisionとdigestを持つ。
- raw artifactの内容はexport本体に埋め込まない。別操作で取得し、rui側でSHA-256を検証する。
- 履歴欠損・retention失効・未取得reviewは空成功と区別する。取り込み後のscope別coverageへ反映する。
- sourceのepochが変わったら既存checkpointを再利用しない。自動リセットせず、別homeでの初回同期を要求する。

wire schemaの細部がtaisan実装時に変わる場合は、ruiのprotocol fixtureと設計文書を同じ変更で更新する。未実装APIに対するfixture成功を実連携成功として報告しない。

## 6. ruiの証拠モデル

Workはグループ、Runは1つのExecutionとする。Invocationを独立したRunにしない。明示されたrepair attemptが複数ある場合は、それぞれをRemediationとして記録する。

| ノード | 主な属性 |
| --- | --- |
| Run | work key、execution key、開始・終了、状態、base/head、coverage |
| Requirement | dispatch時の要求本文、source revision |
| Invariant | 明示した保存条件、category、assertion |
| Finding | occurrence identity、本文、category、review round、reviewed head、status |
| Remediation | attempt identity、対象finding、target/resulting head、status、sequence |
| Verification | command/check、tested head、status、exit code、scope |
| Outcome | execution/review/publicationのscope、state、head |

全ノード・辺は`source installation + epoch + source id + revision`で識別する。ローカルIDはこのtupleから決定的に生成する。同じ本文、同じPR、同じ時刻を同一性の根拠にしない。

保存する共有情報は、source recordのdigest、artifact IDとbyte digest、locator、assertion、取得時点、mapping version、source順序番号である。assertionは`observed`、`source_claim`、`human_inference`、`model_interpretation`を分ける。

利用する辺は次に限定する。

- Run → Requirement: ADDRESSES
- Run → Invariant: MUST_PRESERVE
- Run → Finding/Remediation/Verification: HAS_FINDING / HAS_REMEDIATION / HAS_VERIFICATION
- Finding → Invariant: VIOLATES
- Remediation → Finding: ADDRESSES
- Verification → Remediation: VALIDATES
- Run → Outcome: RESULTED_IN

`VALIDATES`は「検証対象である」を意味し、成功そのものを意味しない。`tested_head == resulting_head`が確認できなければ、辺を作らずgapにする。成功checkが1件あるだけで、run全体やfinding解決を成功としない。

関係はsourceが明示したものだけを作る。時刻・コミット順・文章の類似だけから関係を作らない。sourceにcategoryやinvariantがない場合は欠落として扱う。初期版では自動分類しない。将来の注釈は、著者・根拠を持つ別レコードとして扱う。

初期検索では`model_interpretation`をmatchや検証成功の根拠にしない。人の推論は表示して利用できるが、推論であることを表示する。

## 7. 保存・同期・障害の規則

Rustの単一Cargo packageと、組み込みRelateのディレクトリstoreを採用する。サーバーと別のmetadata DBは導入しない。Relateは公開git dependencyのrevision `295cf6a9441f797783e3fe88b6206b8ad4016219`、default features無効で固定する。Cargo.lockをcommitし、依存licenseを記録する。

```text
RUI_HOME/
  config.toml
  graph/
  objects/sha256/<digest>
  staging/<sync-id>/
  lock
```

- 同期はhome単位の排他writerとする。検索と同期の同時実行は初期版では明示的なbusyエラーにする。ロック取得のためにサービスを起動しない。
- export全ページをstagingへ保存してから検証する。ノードより先に辺が届く場合も、ページ境界で欠落扱いにしない。
- immutable artifactは一時ファイルでdigest確認後、content-addressed pathへrenameする。
- 検証済みrecords、source状態、最終checkpointを同じgraph transactionでcommitする。checkpointだけを先に進めない。
- source処理失敗・artifact hash不一致・不正schema・宣言のない不正参照は同期を失敗させる。公開済みgraphとcheckpointは変えない。
- linkのendpoint revisionは全ページ列または既存の保存済みrevisionから解決する。retention等で解決不能ならsourceは該当ID/revisionを指すgapを明示する。ruiはそのlinkをraw receiptへ保持してgraphには入れず、coverageへ反映する。宣言のない参照欠落をgapへ自動変換しない。sourceが後から証拠を復元した場合は、endpointとlinkの新revisionを差分で再通知する。
- sourceが正規の`gaps`として報告した未取得・retention欠損は、偽の辺や成功へ補完せず、coverageとともに保存する。snapshot transportの完了と履歴の完全性を区別する。
- crashがcommit前ならcheckpointから再取得する。commit後の応答喪失なら保存済みcheckpointを読み、再実行しても重複しない。未参照のobjectsは検索されない。自動GCは初期版に不要。
- 同じsource identity/revisionで異なるdigestはconflictとして拒否する。新revisionの訂正は旧版を保持して受理する。source revision自体はopaqueとし、同一source IDの現行版は単調増加する`revision_seq`で選ぶ。同じID・同じrevision_seqの異なるrevisionはconflictとする。
- 検索対象の現行版は`revision_seq`順で選び、辺は指定されたendpoint revisionへ結び付ける。新しい本文へ古い検証を付け替えない。明示tombstoneだけを廃止と解釈し、exportからの単なる不在は削除とみなさない。

初期上限は1ページ100 records、最大500、export全体20,000 records・64 MiB JSON、artifact単体8 MiB・同期全体128 MiB、source呼び出し30秒・同期全体180秒とする。上限超過は明示エラーで終了し、黙って打ち切ったデータを完全同期として公開しない。設定変更は型付き・正数検証付きで許容する。巨大な履歴は後続の分割同期設計で扱う。

## 8. 検索と出力の契約

`recall`は`--invariant ID`または`--category CATEGORY`の一方を必須とする。ID一致とcategory一致を区別して返す。taisanに分類がない状態では、`history`から使い始められる。

`history`は1 findingの全repair attemptsを順序付きで返し、各attemptにbound verificationを付ける。失敗した修復と後の成功は別の事実として返し、前者が後者を引き起こしたとは述べない。

出力はversioned JSONで、最低限次を含む。

- `schema_version`、`query`、`source`、`last_sync`、`coverage`、`warnings`
- `answer.status`: `answered` / `incomplete` / `abstained` / `unanswerable`
- `bundles`: node/edge ID、source revision、関係、assertion、出典、headと検証状態
- `missing_conditions`、`truncated`、`dropped_bundles`、`rows_inspected`、latency

完全な根拠があればanswered、候補に修復や検証が欠ければincomplete、既知の検索範囲に一致候補がなければabstainedとする。finding自体が記録にない場合はunanswerableだが、coverageが不足する場合は「sourceに存在しない」と断定しない。

通常のanswer statusはexit 0で、JSONを読んで区別する。usage/schemaはexit 2、source unavailable/timeoutは3、store/busyは4、conflict/hash不一致は5。診断はstderr、stdoutはJSON1件だけ。未知のflagはusageエラーとする。エラーを空成功や棄権に変換しない。

bundleは既定5・最大20、1本のpathは最大4 hops、探索は最大2,000 rowsとする。上限に達した場合はtruncatedを返し、完全性を主張しない。順序はmatch種別、source sequence、stable IDで決定的にする。利用者が任意Cypherを渡す機能は作らない。

## 9. scaffoldの構成

```text
Cargo.toml
Cargo.lock
rust-toolchain.toml
src/
  lib.rs
  main.rs
  cli.rs
  model.rs
  protocol.rs
  source.rs
  sync.rs
  graph.rs
  query.rs
tests/
  cli_contract.rs
  sync_recovery.rs
  retrieval.rs
  fixtures/taisan-evidence-v1/
docs/
  architecture.md
  source-contract.md
  usage.md
.github/workflows/ci.yml
AGENTS.md
README.md
.gitignore
```

`source.rs`はprotocol fixtureと実taisan processの2つだけを実装する。DB操作は`graph.rs`、同期制御は`sync.rs`へ集める。汎用plugin frameworkやworkspace分割は不要。

主要な境界のスケッチは次とする。wire型とdomain型を分け、エラーの分類を境界で確定する。

```rust
trait EvidenceSource {
    fn export_page(&mut self, request: ExportRequest) -> Result<ExportPage, SourceError>;
    fn fetch_artifact(&mut self, reference: &ArtifactRef, output: &Path)
        -> Result<(), SourceError>;
}
fn normalize(batch: VerifiedBatch) -> Result<EvidenceBatch, MappingError>;
fn sync(source: &mut dyn EvidenceSource, store: &mut Store, limits: &Limits)
    -> Result<SyncReport, SyncError>;
fn recall(store: &mut Store, query: RecallQuery) -> Result<SearchReport, QueryError>;
fn history(store: &mut Store, query: HistoryQuery) -> Result<SearchReport, QueryError>;
```

これは署名の設計であり、コンパイル済みコードではない。ID・revision・digestをnewtypeにし、statusはenumにする。JSON Valueと文字列の寄せ集めをdomain APIにしない。

## 10. 初期タスクと完了条件

タスクIDは企画内の識別子であり、既存GitHub Issue番号ではない。実装エージェントは対象rui repoにIssueを作成し、番号をbranch・commit・PRへ結び付ける。各PRの前に対象テストを実行する。

### R0: scaffoldと実行契約

依存なし。Rust CLI、library、JSON envelope、型付きエラー、CI、合成fixtureディレクトリを作る。taisan実機がなくてもcargo build/testが成功する。`--help`、`--version`、未知flag、stdout/stderr分離を検証する。`sync`や検索の未実装経路を成功として返さない。

### R1: protocolと証拠モデル

R0とtaisan側T1のprotocol schema・fixture確定に依存。taisan Proposalのv1 schemaを型として定義し、entity revision・endpoint・assertion・artifact・gapを検証する。source snapshotが実行中に更新されても、ページ列が同じsnapshotに固定されるfixtureを作る。成功、失敗、未収束、未検証、訂正、source unavailable、retention gapを含める。fixture本文はすべて新規の合成データとする。

### R2: 原子的・再開可能な同期

R1に依存。fixture sourceから複数ページを取得し、artifact digest検証、正規化、graph保存、checkpoint commit、再open検証まで通す。正常な再同期でレコードが増えない。2ページ目の失敗、誤digest、同revision conflict、commit前crash、commit後応答喪失、busyをユーザーの観測結果でテストする。sourceの正常なgapとtransport失敗を区別する。旧revisionを保持し、訂正後も検証headを付け替えない。

### R3: historyとrecall

R2に依存。historyから実装し、次にinvariant/categoryのrecallを実装する。合成fixtureで2回の修復の失敗・成功を別々に返す。誤head、不明verification、model解釈、category欠落、候補なし、結果上限を確認する。全返却辺の出典が保存artifactの断片へ解決でき、fixtureの意味内容と一致することを検証する。

### R4: taisan process adapter

R2とtaisan側T1〜T3に依存。shellを介さずargvで実行し、既存CLI envelopeと内側protocolを検証する。fake executableで不正JSON、未知version、非ゼロ終了、timeout、oversized output、installation変更を試す。実連携では初期同期・差分同期・ページ中更新・訂正・retention gap・taisanへのwrite操作ゼロを確認する。taisan API未完成ならfake経路までを完了とし、実連携はblockedと明記する。内部DBの直接読みで迂回しない。

### R5: 利用手順と実運用の小さな試行

R3・R4に依存。利用者が新しいhomeでsource登録→sync→history→recall→explainを再現できる手順を用意する。convergeへの入力例と、検索失敗時の扱いを示す。準備・補正・同期の所要時間、実際に参照した事例、役立たなかった理由を記録する。価値を判定する数値閾値を後付けで作らず、まず利用事実とコストを残す。

最短の実装順はR0とtaisan側T1の契約・fixture確定→R1→R2→R3。taisan側T2/T3はR2/R3と並行して進め、完成後にR4→R5を通す。fixtureでの完了とlive連携の完了を別に報告する。

## 11. 初期版の検証と納品

Rust toolchainは実装開始時の既存環境で動作するversionへ固定する。8 GB環境を想定し、DB server・Dockerは不要。ローカルでは対象テストを順に実行し、CIで次を実行する。

```sh
cargo fmt --all --check
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

納品にはCLI、合成fixture、同期・検索の実行例、API version、検証結果、残ったsource gapを含める。privateな実行履歴、ローカル設定、資格情報、実storeをcommitしない。自動patch適用やtaisanへのmutationがないことも確認する。

新規repoは独立した履歴で開始する。依存は公開先から解決し、開発者のローカルcheckoutへのpath dependencyや環境固有の必須パスを置かない。ライセンスは所有者の選択を記録してから公開し、未決の間は`publish = false`とする。

## 12. 初期版の成功の定義

成功は「実データから引用可能な修復事例を、無理なく同期して取り出せること」とする。fixture通過だけで日常の有用性を主張しない。初期版は人・convergeが使える検索情報を提供し、最終判断と実行責任は呼び出し側に残す。
