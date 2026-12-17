# ty-mccabe の設計

## 目的

関数を分けても、分岐をほかの関数へ移しても下がらない McCabe の複雑度を出す。下げる方法は「分岐を減らす」か「まとまった単位を閾値以上の大きさで切り出し、それ自身の数で確かめる」だけにする。

道具がするのは、ty の答えで呼び出しのグラフを作り、そのグラフで複雑度を計算することだけ。グラフの情報は ty の公開の関数（言語サーバーが使うもの）と、可視性を上げただけの ty・ruff の関数（9）の答えだけから取る。Python の意味（どの構文がどの特殊メソッドを呼ぶか、継承の順など）を道具の側で写さず、ty の構造（推論の結果・キャッシュの型・推論の進み方）も変えない。ty が答えない所は数えず、8 に限界として書く。

## 1. 単位

複雑度を出す単位（グラフの節）は、ty の意味の索引（`semantic_index`）のスコープのうち、関数（`def`）とモジュールの最上位。

- クラスの本体は、それを書いた単位（モジュールの最上位か関数）の一部。メソッドは関数。
- 関数の中に書いた関数は、囲む関数（クラスを通り抜けて最も近い関数）と同じ組にする（3 の組）。
- lambda・内包表記は単位にせず、書いた単位の一部にする。

## 2. 単位の分岐の数

ruff の C901 の数え方（`get_complexity_number`。9 で可視性を上げる）を使う。C901 は、中に書いた `def` を「1 + その def の本体の分岐」として外に足す。これはその def の C901 の数と同じで、クラスの中に書いた def も足す。

- **関数**: C901 の数から、その関数だけの分岐を出す。C901 は、`ruff_linter` を同じコミットで組み込み、C901 だけを閾値 0 で掛けたもの（`# noqa` と範囲で抑えるコメントは効かせない）。関数だけの分岐 = C901 の数 − 1 − Σ（中に書いた def の C901 の数）。
- **モジュールの最上位**: モジュールの文に `get_complexity_number` を当てた数 − Σ（関数の外に書いた def の C901 の数）。

## 3. 複雑度

- 単位 u の複雑度 = u と、u から「閾値未満の単位」だけを通って辺を辿れる単位の、分岐の数の和 + 1。
- 閾値以上の単位への辺は 1 つの文として扱い、その先は数えない。閾値以上の単位は、それ自身の数で出る。
- 呼び合う単位の組（強連結成分。中に書いた単位は外の関数と同じ組）は、組を 1 つの単位として数える。呼ぶ先の組から順に決める。
- 閾値は引数で決める（既定 10。ruff の C901 の既定と同じ）。

この定義で、ty が辺を答えた範囲では、どの分岐も次のどちらかになる。

- 閾値以上のどれかの単位の数に入る。
- その分岐を辿れる範囲全体が閾値未満である。

## 4. 辺

単位の中の式・文を歩き、次の位置で ty に定義を聞く。答えが単位なら辺にする。中に書いた関数の本体はその関数の単位なので入らないが、デコレータ・引数の既定値と注釈・戻り値の注釈・型引数は、def を実行する外の単位に入る。

| 位置 | 聞く ty の関数 | 答え |
|---|---|---|
| 名前 | 定義への移動 `goto_definition` | 名前が指す定義（自分のプロジェクトの stub は実行時のソースへ写す）。呼ぶ所に限らない。関数を値として書いた所（コールバック・表に入れた関数・返した関数）も、書いた単位からの辺になる |
| 属性 | `ImplementationsFinder::for_attribute`（受け手がクラスのインスタンスでなければ定義への移動） | 受け手の型の継承の順で選ばれるメンバーと、受け手の型の下位のクラスでの上書き（兄弟のクラスは入らない）。property は、読む・書く・消すに応じて getter・setter・deleter |
| 属性で、クラスの本体で代入したメンバー（`m = f`・`p = property(f)`） | `binding_type`（9） | ty が代入に付けた型の関数、または property の accessor |
| 属性で、受け手の型が Protocol のインスタンス | `Type::is_assignable_to`・`to_instance_approximation`・`mro_member_definitions`（9） | 調べるファイルのクラスのうち、インスタンスを ty が Protocol へ代入できると答えたクラスで、ty が継承の順で選ぶ同じ名前のメンバー（基底から継いだものも）。Protocol の実装は、クラスを定義した単位でなく、使う側で数える（下位のクラスの上書きと同じ） |
| 二項演算子・単項演算子（`not` も） | `definitions_for_bin_op`・`definitions_for_unary_op` | ty が演算子で呼ぶと決めた特殊メソッド |
| 呼び出し | `call_signature_details` | 呼ぶものの定義。クラスならコンストラクタ（`__init__`・`__new__`）、呼ぶ値の型が関数の共用型なら要素それぞれ |
| 呼び出しで、呼ぶ値の型が関数 | `FunctionType::definition`（9） | overload の関数なら実装（ty が呼び出しで答えるのは overload の宣言） |
| クラスのパターン `case C(x=1)`・`case C(1)` | `ImplementationsFinder::for_attribute`、位置は `class_pattern_positional_sources`（9） | パターンが読む `C.x`。位置で照らす属性の名前は、ty が `__match_args__`・dataclass の欄から答える |
| import する名前のドットで区切った部分 | 定義への移動 | モジュール（そのモジュールの最上位への辺）。`from . import x` の x がサブモジュールなら、そのモジュール |
| `from . import x`（モジュールを書かない相対の import） | `SemanticModel::resolve_module` | その段のパッケージ |
| `from m import *` | `static_dunder_all`・`definitions_for_imported_symbol` | ty が静的に読める m の `__all__` の名前（サブモジュールなら、そのモジュール） |
| モジュールの最上位 | `file_to_module`・`ModuleName::parent`・`resolve_module` | 親のパッケージ（Python はモジュールを実行する前に親のパッケージを実行する） |

名前・属性・呼び出しの答えは関数の単位だけを、import の答えはモジュールの最上位だけを、辺の先にする（モジュールの名前を書いても、そのモジュールを実行しない）。

ty は、変えられるコンテナ（辞書・リスト）に入れた関数の型を、呼べるものの型（`Type::Callable`）に広げる。その要素を呼ぶ所（`table[k]()`）は、どの関数かを ty が決めていないので辿らない。関数は、表に名前を書いた単位で数える。

実装への移動（`goto_implementation`）は、プロジェクトのすべてのファイルを見る。辺の先は調べるファイルのメソッドの単位だけなので、同じ `ImplementationsFinder` を、同じ名前のメソッドの単位があるファイルについてだけ引く。答えは、受け手の型・名前・読むか書くか消すかの組ごとに覚える（`for_attribute` はこの 3 つだけで答えを決める）。

## 5. 出力

- 何も付けないとき: 分からない所と、数の要約だけを出す（CI 向け）。
- `--list`: 閾値以上の単位を、大きい順に出す。行は「複雑度・単位だけの複雑度（関数は C901 と同じ）・ファイル:行 名前」。名前は、外の関数・クラスの名前をドットでつないだもの。モジュールの最上位は `<module>`。
- `--all`: すべての単位を出す。
- `--explain <単位>`: その単位の数に入れた単位と、それぞれの分岐の数を出す。分からない所も出す。
- 分からない所: 属性で、受け手の型を ty が Any・Unknown と答えたもの（共用型の要素にあるものも。`HasType::inferred_type` が `Type::Dynamic`）。行は `分からない（受け手の型が分からない）: ファイル:行 属性の式（単位 の中）`。
- 終了コード: 分からない所が無ければ 0、あれば 1、道具が動けなければ 2（読めないファイル・読めないディレクトリ・構文の誤り・UTF-8 でない引数など）。

## 6. 数を下げる方法

| 操作 | 数への効き方 |
|---|---|
| 分岐を減らす | 下がる |
| 閾値以上の単位を切り出す | 元の単位から切り出した分が抜ける。切り出した単位はそれ自身の数で出る |
| 閾値未満の関数・メソッドに分ける（呼ぶ所を ty が答えるもの） | 呼ぶ側へ展開されて元に戻る |
| 分岐を、ty が呼ぶ先を答えない所へ移す（8） | 使う側から抜ける。移した先は、それ自身の数で出る |

閾値以上の単位を確かめた（Lean で証明した、テストで固めた）かどうかは、道具は扱わない。道具が出す閾値以上の一覧が「確かめる単位の一覧」で、確かめたかどうかは使う側が別に確かめる。

## 7. 測った時間

型推論は、`ty check` と同じく、ファイルを rayon で並べ、ジョブごとに ty のデータベースを複製して回す（ty_project の `map_with_db`）。

ある非公開の Python のプロジェクト（708 ファイル、単位 4571）で、`--threshold 5` のとき、8 コアの機械で全体が 3.3 秒（CPU 6.9 秒）かかる。型推論が 1.1 秒、辺が 2.0 秒。

| 段階・問い合わせ | 時間 |
|---|---|
| 型推論（並べたとき。1 本で回すと 3.2 秒） | 1.1 秒 |
| 辺: 名前（`goto_definition`、10.9 万回） | 0.54 秒 |
| 辺: 属性（2.8 万回。うち Protocol 0.40 秒、下位のクラスの探索 0.09 秒） | 0.82 秒 |
| 辺: 呼び出し（2.3 万回） | 0.41 秒 |
| 辺: 演算子・import ほか | 0.23 秒 |

- 型推論のうち、診断を作る分は命令の約 2% で、省いても効かない。
- 下位のクラスの上書きを、属性の組ごとに調べるファイルのすべてで引くと、辺だけで 24.8 秒かかった。同じ名前のメソッドの単位があるファイルだけを見ると、答えは同じで 0.09 秒になる。

## 8. 受け入れた限界

ty が呼ぶ先を答えない所は、辺にしない。そこへ移した分岐は使う側の数に入らず、移した先の単位の数で出る。道具の側で Python の意味を写して補わず、ty の推論に手を入れて答えを取り出すこともしない。ty の答えが増えれば、そのまま数に入る。

迂回の例（`tests/fixture/evade/`）では、限界に当たる例の行に、本来の数（`期待`）と今の数（`限界`）と理由を書く。テストは今の数と照らすので、ty の答えが増えて数が変われば落ちる。そのときは限界を書き直す。

- **暗に呼ぶ特殊メソッド**: 比較・`in`・真偽の判定（`if x:`・`match` のガード・内包表記の `if`）・`for`・内包表記の `for`・`yield from`・`*x`・`with`・添字（読む・書く・消す。クラスの添字の `__class_getitem__` も）・`+=`・`await`・f 文字列・値のパターン（`case 1:` の `==`）。ty は推論の中でこれらを解くが、呼ぶ定義の記録（`Bindings`）をその場で捨て、公開の関数でも答えない（二項・単項の演算子だけは答える）。
- **組み込みの関数が中で呼ぶ特殊メソッド**: `len(x)` の `__len__`（クラスの値なら metaclass の `__len__`）、`str(x)` の `__str__`、`round`・`min`・`zip`・`filter`・`list`・`reversed`・`isinstance`（metaclass の `__instancecheck__`）・`copy.copy` など。ty は組み込みの関数を typeshed の関数として解くだけで、中で呼ぶ特殊メソッドを答えない。
- **記述子の `__get__`・`__set__`、`__getattr__`**: ty が解くときに `Bindings` を捨てる。Protocol を `__getattr__` で満たすクラスも、ty が継承の順で選ぶメンバーが無いので辿らない。
- **`+=` の属性**: `x.p += v` は、ty が属性を書く所としてだけ答えるので、getter で読むことを辿らない。
- **演算子の特殊メソッドの、下位のクラスでの上書き**: ty の `definitions_for_bin_op`・`definitions_for_unary_op` は、受け手の型の特殊メソッドだけを答える。
- **下位のクラスが、受け手の型でない別の基底から継いだメソッド**（`class Child(Mixin, Base)` の `Mixin.m`）: ty の実装への移動は、メソッドを自分で書いた下位のクラスしか答えない。
- **stub のクラスを受け手の型にした所の、下位のクラスでの上書き**: ty の実装への移動は、stub のクラスから実行時のソースの下位のクラスを探さない。
- **コンストラクタの overload と、代入した overload の関数**: ty は呼び出しで overload の宣言だけを答える（関数の値を呼ぶ所は、ty の関数の型から実装を引く）。
- **metaclass の `__call__` と、metaclass の `__match_args__` の property**: ty が答える形が無い。
- **デコレータを当てる呼び出し**: `@d def f` で ty が答えるのは d の式。d を当てる呼び出しが呼ぶもの（`@D()` が作った値の `__call__`、`@C` の `__init__`）と、d が受け取った f を中で呼ぶこと（値の流れ）は数えない。
- **stub が属性として宣言したサブモジュール**: ty の定義への移動が属性の宣言を答えるので、import しても、そのモジュールへ辺を引かない。
- **Protocol を満たすクラス・下位のクラス**: 実際にその値が渡されなくても、満たすクラスと下位のクラスの実装を数えるので、多めに数えることがある。
- **分からない所**: 出すのは、受け手の型を ty が Any・Unknown と答えた属性だけ。名前を文字列で引く所（`getattr(x, "m")`・`getattr(x, name)`・`globals()`・`__dict__`・`eval`・`importlib.import_module`）は、ty に見分ける区別が無く、関数の一覧を道具が持つと自作の決まりになるので、辿らず、出さない。
- **分岐の数え方は ruff の C901**: 条件式（`a if c else b`）・内包表記の `if`・`and`・`or`・`assert` は分岐に数えない。`if` を条件式に書き換えると数は下がる。

## 9. ty・ruff に当てるパッチ

ty・ruff の中にすでにある関数の可視性を上げる（`pub` にする）だけのパッチ（`patches/ty.patch`）を、Cargo.toml の rev の ruff に当てて使う（`scripts/prepare_ty.py` が `vendor/ruff` に用意し、Cargo.toml の `[patch]` がそこを使う）。関数の中身・型・キャッシュ・推論の進み方は変えない。外へ返せない型（`ProtocolClass`）を返す関数は、その型の可視性も上げる（関数は足さない。呼ぶ側が `*` でクラスの型を取る）。

| 関数 | 何に使うか |
|---|---|
| ruff の `get_complexity_number`（と、それを含むモジュール `rules`・`function_is_too_complex`） | モジュールの最上位の分岐の数（2） |
| ty の `FunctionType::definition` | overload の関数の実装 |
| ty の `class_pattern_positional_sources`・`ClassPatternPositionalSource`（と、それを含むモジュール `match_pattern`） | クラスのパターンが位置で読む属性 |
| ty の `binding_type` | クラスの本体で代入したメンバーの関数・property |
| ty の `Type::to_instance_approximation` | Protocol を満たすかを聞く、クラスのインスタンスの型 |
| ty の `Type::static_member`・`Type::module_literal` | ty-types（10）の `--names` が、モジュールの中の点でつないだ名前を、ty のメンバーの解決で引く（モジュールの型を作る） |
| ty の `Type::in_type_expression`・`InferenceFlags`（と、再エクスポートする `types`） | ty-types（10）の `--names` の `annotation` が、名前を型の式として読んだ答えを出す（値の型からは `Annotated`・別名・`NewType` の意味が分からない）。`in_type_expression` の可視性を上げ、`InferenceFlags` を pub にして `types` から再エクスポートするだけ |
| ty の `mro_member_definitions` | Protocol を満たすクラスで、継承の順で選ばれるメンバー |
| ty の `ClassLiteral::iter_mro`・`ClassBase::into_class`（と、それを返す `MroIterator`・`mro` モジュール） | ty-types（10）が、クラスの欄を継承の順（MRO）で集める（基底の本体の注釈のある名前） |
| ty の `ProtocolInstanceType::class_origin`・`ProtocolClass`（と、それを含むモジュール `protocol_class`）・`materialization_kind`、`BoundMethodType::function`・`self_instance`、`FunctionType::overloads_and_implementation`・`OverloadLiteral::definition` | ty-types（10）が、プロトコルのクラス、束縛メソッドの関数と受け手、overload の宣言を読む |
| ty の型の enum（`Type`・`ClassLiteral`・`ClassType`・`GenericAlias`・`LiteralValueTypeKind` など）・`Signature`・`Parameter`・`Parameters`・`PlaceAndQualifiers` と、それらの関数・フィールド（`signature`・`last_definition_signature`・`class_member`・`instance_member`・`explicit_bases`・`body_scope`・`defining_class`・`enum_class` など。一覧は `patches/ty.patch`） | ty-types（10）が型の木と宣言を読む。型・関数・フィールドの可視性を上げ、`types` から再エクスポートするだけ |

ty の版を上げてパッチが当たらなければ、版の追従は PR を開いて止まり、人がパッチを直す。

## 10. ty-types（型の木の JSON）

`ty-types [--module <完全なモジュール名>]… [--expressions <JSON のファイル>] [--only <JSON のファイル>] [--names <JSON のファイル>] [--implementers <JSON のファイル>] <ファイル…>` は、ty の型を構造のまま JSON で出す。プロジェクトの根は今のディレクトリ（ty-mccabe と同じく、ty の設定と仮想環境を読む）。
出すファイルの名前は、今のディレクトリからのパス。`--module` は何回でも書け、ファイルのパスと混ぜてよい。標準出力に JSON を 1 つ出す。

`ty-types --serve` は常駐する。ty のデータベースを 1 つ作り、標準入力から 1 行に 1 つの問い（`{"files": […], "modules": […], "expressions": {…}, "only": {…}, "names": {…}, "implementers": {…}}`。どれも省ける。`expressions`・`only`・`names` は、ファイルのパスでなく中身そのもの）を読み、標準出力に 1 行に 1 つの答えを書いて flush する。答えは 1 回の出力と同じ形。問いが読めない・形が違うときは `{"error": "…"}` を 1 行返して続ける。入力が閉じたら終了コード 0 で終わる。1 回の起動と常駐は、答えを作る処理を共有する。使う側は名前を 1 つ引いた答えを見てから次の名前を決めるので、起動ごとにデータベースを作らない。

`--expressions <JSON のファイル>` は、式の型を出すファイルと位置を指す。JSON は `{"<ファイル>": [[<開始>, <終了>], …]}`（バイト位置。`<ファイル>` は引数に渡すのと同じ字）。そのファイルの、位置が一致する式だけを `expressions` に出す。一致する式が無い位置は出さない。`--expressions` に在って引数に無いファイルは、引数に渡したのと同じに読む。`--expressions` に無いファイルは `expressions` の鍵を出さない（既定で式は出さない）。聞かれていない式の型は、ty に問い合わせない。

`--only <JSON のファイル>` は、関数・クラスを出す名前を指す。JSON は `{"files": {"<ファイル>": ["<qualname>", …]}, "modules": {"<モジュール名>": ["<qualname>", …]}}`。そのファイル・モジュールは、挙げた qualname の関数・クラスだけを `functions`・`classes` に出す（ファイルに無い qualname は出さない）。挙げていない定義の型は推論しない（`class_mro` も、出した木と出したクラスの分だけ）。`--only` に在って引数に無いファイル・モジュールは、引数に渡したのと同じに読む。`--only` に無いファイル・モジュールは、今と同じに全部出す。

`--names <JSON のファイル>` は、モジュールの中の点でつないだ名前（`A.b`）が指す物を聞く。JSON は `{"<モジュール名>": ["<qualname>", …]}`。出力の最上位に `"names": {"<モジュール名>": {"<qualname>": <答え> | null}}` を足す（`--names` が無ければ鍵ごと出さない）。モジュールは `--module` と同じに ty のモジュールの解決で解く（ファイルを持たない名前空間のパッケージは解けないので、その中の名前は全部 `null`）。名前の部分は先頭から、ty の型のメンバーとして 1 つずつ引く。途中がモジュールなら `Type::static_member`、途中がクラスなら `ClassLiteral::class_member`（そのクラス自身の MRO の定義だけ。メタクラスの属性と `__getattr__` の答えには落ちない）。途中で無い・未束縛なら `null`。

答えは `{"type": <型の木>}` に、指す物によって次を足す。名前を型の注釈として使ったときに意味する型は `"annotation": <型の木>` を足す（`x: 名前` の `x` の型。ty が型の式として読んだ答えで、`Annotated[T, …]` は T、`type` の別名は別名の節、`NewType` は newtype の節、クラスはそのインスタンス）。型として使えない名前（関数・モジュール・普通の値）は鍵を出さない。関数（メソッドを含む。クラスから引いた束縛前の関数も）は `"function"`（`name` は関数の完全な名前、ほかは関数の JSON の鍵と同じ）と `"file"`。クラスは `"class"`（`name` は完全な名前、ほかは `classes` の 1 件と同じ鍵）と `"file"`、そのクラスの MRO は `class_mro` に足す。モジュールは `"module"`（完全なモジュール名）。関数・クラス・モジュールでない値で、名前に点が無い物（モジュールの直下の値）は `"definitions"` を足す。値を定義した文の `{"module": <モジュールの完全な名前>, "name": <その文が定義する名前>}` の並びで、`from x import y as z`・`from x import *` は ty の「定義へ移動」と同じ処理（`definitions_for_imported_symbol`）で元の定義までたどる（`decimal.ROUND_DOWN` は `_decimal` の `ROUND_DOWN`）。条件で定義が分かれる名前は全部を並べ、同じ物は 1 つにする。値の型からは定義の場所が分からないので、値の名前をそろえる使い手（Python を Lean に写す道具）が使う。`"file"` は定義のファイルで、今のディレクトリからのパス。定義が型の定義ファイル（`.pyi`・`vendored://stdlib/…`・`-stubs` のパッケージ）に在り、ty が本物の `.py` の同じ定義を引けたら、`"source": {"file": <本物の .py のパス>, "line": <行>}` を足す（`--names` の答え・`functions`・`classes` の 1 件に足す）。引けない・もともと `.py` の定義なら鍵を出さない。引くのは ty の stub の対応付け（エディタの「定義へ移動」が使う `map_stub_definition`）で、標準ライブラリは、ty が解決できる実行環境（仮想環境の Python）の標準ライブラリが在るときだけ引ける。

`--implementers <JSON のファイル>` は、Protocol を満たすクラスを聞く。JSON は `{"protocols": {"<モジュール名>": ["<qualname>", …]}, "files": ["<ファイル>", …]}`。出力の最上位に `"implementers": {"<モジュール名>": {"<qualname>": ["<クラスの完全な名前>", …] | null}}` を足す（`--implementers` が無ければ鍵ごと出さない）。名前は `--names` と同じに引き、Protocol のクラスでない・引けない名前は `null`。`files` のファイルのクラス（関数の中のクラスも）のうち、インスタンスを Protocol のインスタンスに代入できると ty が答えた物（`Type::is_assignable_to`。4 の辺の Protocol のメンバーと同じ判定）を、ファイルの順・定義の順に並べる。Protocol のクラス自身と、ほかの Protocol のクラスはインスタンスを作れないので並べない。並べたクラスの MRO は `class_mro` に足す。Protocol は実行時の値のクラスに残らない（構造で満たし、MRO に入らない）ので、Protocol の型の値でメソッドを呼ぶ所の呼ぶ先を値のクラスで分けたい使い手（Python を Lean に写す道具）が使う。

`--module` の名前は、ty のモジュールの解決（プロジェクトの設定・環境と同じ解決。stub が在れば stub、ty に入っている typeshed も）でファイルにし、そのファイルの関数とクラスを出す（式は出さない）。解決できない名前（ファイルを持たない名前空間のパッケージを含む）は `{"error": "unresolved"}`。`--module` のファイルも、読めないファイル・構文の誤りがあれば、ファイルの引数と同じく終了コード 2 で止まる。

形:

```
{"class_mro": {"<クラスの完全な名前>": ["<基底の完全な名前>", …]},
 "files": {"<ファイル>": {
  "functions": {"<qualname>": {"line": 12,
      "parameters": [{"name": "x", "kind": "positional_only|positional_or_keyword|var_positional|keyword_only|var_keyword", "has_default": false, "type": <型の木>}],
      "result": <型の木>,
      "decorators": [<型の木 または null>…],
      "is_async": false,
      "overloads": [{"parameters": [...], "result": <型の木>}…]}},
  "classes": {"<qualname>": {"line": 3, "bases": [<型の木>], "fields": [{"name": "x", "owner": "<宣言したクラスの完全な名前>", "type": <型の木>}]}},
  "expressions": [{"start": <バイト位置>, "end": <バイト位置>, "type": <型の木>, "call": {"parameters": [...]}}]（`--expressions` で聞いたファイルだけ。`call` は呼び出しの式だけ）
}}, "modules": {"<モジュール名>": {"file": "<ty が解決したパス>", "functions": {...}, "classes": {...}}
  または {"error": "unresolved"}}}
```

- 関数は、ファイルの中の `def`。`parameters` は定義の文が書いた引数の並び（位置専用・普通・`*args`・キーワード専用・`**kwargs` の順。名前・種類・既定値の有無を書いた通りに出す）。`**kw: Unpack[TD]` は `var_keyword` の 1 つで、型は TD（`typed_dict`）。TD の鍵は引数として並ばない（ty は鍵を引数に開いて持つが、書かれた宣言を出す）。引数の型は注釈の型。注釈の無い引数は、ty が本体で決めた型（既定値からの推論の結果など。ty の答えのまま。注釈も既定値も無ければ Unknown）。戻り値は宣言の戻り値。
- qualname は、クラスの中は `C.m`、関数の中は `f.<locals>.g`。同じ qualname の定義が複数（overload と実装）あるときは、ファイルで後の定義（実装）で上書きし、実装自身の宣言を書く。
- decorators は、デコレータの式の型を上から順に並べる（`property`・`staticmethod`・`classmethod`・`overload` は、その式の型の木で分かる）。ty が型を答えないデコレータは `null` で残す（並びの位置を保つため）。
- is_async は、`async def` なら `true`。
- overloads は、実装の関数の overload の宣言を、ソースの順に並べる。overload が無い関数は空。形は `parameters`・`result` だけ（実装の宣言は `parameters`・`result` に入る）。
- クラスの欄は、クラス本体の直下の `x: T` の文（注釈のある名前）を、自分から MRO の順に、基底クラスの分も足したもの（`builtins.object` は除く）。自分の欄が先で、基底の欄は本体の順。同じ名前を複数のクラスが宣言していたら、MRO で先のクラスの 1 件だけ入る。`owner` は宣言したクラスの完全な名前。型は ty がクラスのメンバーとして答える型（基底がジェネリックなら、型の引数を当てた後の型）。
- `expressions` は、`--expressions` で聞いた位置の式のうち ty が型を答えるもの。答えない式（代入の左辺の組・生成器式の全体・注釈の添字の中の組）は出さない。位置は UTF-8 のバイト位置。
- `call` は、呼び出しの式で ty が選んだ宣言の引数の並び（形は関数の `parameters` と同じ）。overload は引数の型で選んだ 1 つ、型変数はこの呼び出しで決まった型を当てる。束縛したメソッドの `self` と、クラスを呼んだときの `self`・`cls` は除く。型の検査が通らない呼び出しは、引数の対応が最も多い宣言になる（ty の `resolved_call_signature` の答えのまま）。宣言の引数と表示する引数の数が違う呼び出し（`ParamSpec` の宣言など）は出さない。
- `class_mro` は、出した型の木に出たクラス（`class`・`literal.class`・`typed_dict`・`newtype` の節）と、`classes` のクラス自身の完全な名前ごとに、ty の MRO の順の基底の完全な名前を出す。自分と `builtins.object` は除く。型の引数は付けない。ty がクラスの基底と答えないもの（Any・動的な基底・`Protocol`・`Generic`・TypedDict の特殊形式）は名前が無いので除く。ABC の基底は ty が答える名前（`typing.Iterable`）で出る。`newtype` は、ty が `NewType` を基底の型の下位として扱うので、基底のクラスと、その MRO を並べる（基底が `float`・`complex` のときは空）。

型の木（Lean 側と同じく、定数は完全な名前、引数は入れ子）:

- インスタンス: `{"class": "<定義したモジュールの完全な名前>.<qualname>", "args": [...]}`。`int` は `builtins.int`、`Mapped[int]` は `<定義したモジュール>.Mapped` と args。タプルは `builtins.tuple` で、長さが決まれば `elements`、決まらなければ args に要素の共用型を 1 つ。
- `{"none": true}`、`{"never": true}`
- `{"type_of": <インスタンスの木>}`: クラスそのもの（`type[X]`・クラスのリテラル）。`type[X]` の X が型変数なら `{"type_of": {"typevar": "<名前>"}}`、`Any` などの動的な型なら `{"type_of": {"dynamic": "<名前>"}}`。X がプロトコルなど、それ以外なら `{"other": "SubclassOf<variant の名前>"}`（今は `SubclassOfProtocol`）
- `{"union": [...]}`、`{"intersection": [...], "negative": [...]}`
- `{"literal": {"kind": "int|str|bytes|bool|enum", "value": ..., "class": "<完全な名前>"}}`
- `{"class": "builtins.str", "args": [], "literal_string": true}`: `LiteralString`
- `{"truthiness": "truthy|falsy"}`: 真偽の判定で決まる型（`if x:` の中の x の否定に入る型。`negative` の中に出る）
- `{"class": "<完全な名前>", "args": [...], "protocol": true}`: クラスから作った Protocol（`protocol` が付くのは Protocol のインスタンスだけ）。合成の Protocol は `{"other": "SyntheticProtocol"}`。
- `{"newtype": "<完全な名前>", "base": <型の木>}`: `typing.NewType` の型
- `{"bound_method": {"function": "<完全な名前>", "self": <型の木>}}`: 関数を束縛したメソッド（`c.m`）。束縛した関数でない物は `other`
- `{"property": {"getter": <型の木> または null, "setter": <型の木>}}`: property そのもの（`C.p` のようにクラスから読んだ値）。`setter` は setter が在るときだけ鍵を出す（在れば書ける）
- `{"callable": {"parameters": [<型の木>…] または null, "result": <型の木>}}`: 宣言が 1 つで、引数が標準の並びのときだけ引数の型を書く。それ以外は null（戻り値は宣言の戻り値の共用型）
- `{"function": "<モジュール>.<qualname>"}`、`{"module": "<名前>"}`
- `{"typevar": "<名前>"}`、`{"dynamic": "any|unknown|…"}`
- `{"typed_dict": "<完全な名前>"}`、`{"alias": "<完全な名前>", "value": <型の木>}`。別名の値の中で、今開いている途中の同じ別名にもう一度当たったら、`{"alias": "<完全な名前>"}`（`value` は無い。`type J = int | list[J]` の内側の `J`）
- どれにも当たらない物: `{"other": "<ty の enum の variant の名前>"}`。表示用の字（hover の文字列）は使わない。`KnownInstance`・`SpecialForm` など、ty の答えを型の木に写さない物もここに入る。materialize の途中のプロトコルは `{"other": "ProtocolInstance"}`。

名前の出どころ: モジュールの名前は ty のモジュールの解決が答える名前。解決できないファイルは、ファイルの場所を書く。ty が作ったクラス（`type(...)`・namedtuple など）は定義の文が無いので `{"other": "DynamicClass"}`。

限界（8 と同じく、ty が答える所だけを書く）:

- ty は `float` の注釈を `float | int` の共用型として持つ（数の昇格）。JSON もそのまま書く。
- 注釈の無い引数は、ty の宣言では Unknown で、本体で決めた型（既定値からの推論）は `union` の中に入る。
- `tests/types.rs` が、この形と上の決まりを固める。
