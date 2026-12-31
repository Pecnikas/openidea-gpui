//! The cases of the web version's `semantic/php/*.test.ts` for [`super::php_rewrites`]. `‸` is the caret.

use crate::{Intention, IntentionStyle, LanguageId, Syntax};

enum Is {
    Text(&'static str),
    /// The text has this in it; an empty one only asks for the intention.
    Contains(&'static str),
    Lacks(&'static str),
    Absent,
}
use Is::{Absent, Contains, Lacks, Text};

fn at_caret(marked: &str, level: Option<&str>) -> (String, Vec<Intention>) {
    let at = marked.find('‸').expect("a caret");
    let text = marked.replacen('‸', "", 1);
    let style = IntentionStyle { unit: "    ".into(), php_level: level.map(str::to_owned), ..Default::default() };
    let found = Syntax::new().intentions(&LanguageId::new("php"), &text, at..at, &style);
    (text, found)
}

fn check(title: &str, cases: &[(&str, Is)]) {
    let mut wrong = Vec::new();
    for (marked, is) in cases {
        let (text, found) = at_caret(marked, None);
        let done = found.iter().find(|i| i.title.starts_with(title)).map(|intention| {
            let mut out = text.clone();
            for (range, insert) in intention.edits.iter().rev() {
                out.replace_range(range.clone(), insert);
            }
            out
        });
        let (ok, expected) = match (is, &done) {
            (Text(t), done) => (done.as_deref() == Some(*t), format!("{t:?}")),
            (Contains(t), done) => (done.as_ref().is_some_and(|d| d.contains(t)), format!("with {t:?}")),
            (Lacks(t), done) => (done.as_ref().is_some_and(|d| !d.contains(t)), format!("without {t:?}")),
            (Absent, done) => (done.is_none(), "nothing".to_owned()),
        };
        if !ok {
            wrong.push(format!("{marked:?}\n  expected {expected}\n  actual   {done:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} cases:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

#[test]
fn arrays_get_the_short_syntax() {
    check(
        "Convert to short array syntax",
        &[
            ("<?php $a = ‸array(1, 'k' => 2, ...$y);", Text("<?php $a = [1, 'k' => 2, ...$y];")),
            ("<?php return ‸array();", Text("<?php return [];")),
            ("<?php $a = ‸ARRAY (&$x,);", Text("<?php $a = [&$x,];")),
            ("<?php function f(array $a = ‸array()): array {}", Text("<?php function f(array $a = []): array {}")),
            ("<?php ‸array($o, 'm')(array_map($f, $a));", Text("<?php [$o, 'm'](array_map($f, $a));")),
            (
                "<?php $a = ‸array(\n    'array(1)', // array(2)\n    (3),\n);",
                Text("<?php $a = [\n    'array(1)', // array(2)\n    (3),\n];"),
            ),
            ("<?php $a = ‸array /* ids */ (1);", Text("<?php $a = /* ids */ [1];")),
            (
                "<?php $a = ‸array(array(), [array(1)], f(array(2)), fn(array $x) => array($x));",
                Text("<?php $a = [[], [[1]], f([2]), fn(array $x) => [$x]];"),
            ),
            ("<?php $a = array(‸array(1), array(2));", Text("<?php $a = array([1], array(2));")),
            (
                "<?php $a = ‸array(User::new(), Foo::list(array(1)), f(default: 1), X::match(array(2)));",
                Text("<?php $a = [User::new(), Foo::list([1]), f(default: 1), X::match([2])];"),
            ),
            (
                "<?php $a = ‸array(Foo::array(1), function () { Foo::array(array(2)); });",
                Text("<?php $a = [Foo::array(1), function () { Foo::array([2]); }];"),
            ),
            ("<?php $a = ‸array($x |> f(...), array(1));", Text("<?php $a = [$x |> f(...), [1]];")),
            ("<?php $a = arr‸ay(1);", Text("<?php $a = [1];")),
            ("<?php $a = array‸(1);", Text("<?php $a = [1];")),
            ("<?php $a = array(‸1);", Text("<?php $a = [1];")),
            ("<?php $a = array(1‸);", Absent),
            ("<?php $a =‸ array(1);", Absent),
            ("<?php $a = array(f(‸1));", Absent),
            ("<?php $a = ‸[1];", Absent),
            ("<?php $a = (‸array) $b;", Absent),
            ("<?php function f(‸array $a) {}", Absent),
            ("<?php ‸list($a) = $b;", Absent),
            ("<?php ‸array_map($f, $a);", Absent),
            ("<?php $o->‸array(1);", Absent),
            ("<?php $o?->‸array(1);", Absent),
            ("<?php Foo::‸array(1);", Absent),
            ("<?php Foo::\n    ‸array(1);", Absent),
            ("<?php Foo::/* c */‸array(1);", Absent),
            ("<?php Foo:: // c\n  # d\n  ‸array(1);", Absent),
            ("<?php $a = Foo::‸array(1);", Absent),
            ("<?php f(‸array: 1);", Absent),
            ("<?php f(‸array: array(1));", Absent),
            ("<?php class A { function ‸array($a) {} }", Absent),
            ("<?php $a = 'arr‸ay(1)';", Absent),
            ("<?php // arr‸ay(1)", Absent),
            ("<?php $a = ‸array(1, 2;", Absent),
            ("<?php $a = ‸array(1 2);", Absent),
            ("<?php $a = ‸array(1, array(2);\n$b = array(3));", Absent),
            ("<?php $a = ‸array(array(1);", Absent),
        ],
    );
}

#[test]
fn properties_are_promoted() {
    check(
        "Convert to promoted property",
        &[
            (
                "<?php\nclass User\n{\n    private int $i‸d;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Text(
                    "<?php\nclass User\n{\n    protected readonly ?string $name;\n\n    public function __construct(private int $id, ?string $name = null)\n    {\n        $this->name = $name;\n    }\n}\n",
                ),
            ),
            (
                "<?php\nclass User\n{\n    ‸private int $id;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Contains("(private int $id,"),
            ),
            (
                "<?php\nclass User\n{\n    private int $id‸;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Contains("(private int $id,"),
            ),
            (
                "<?php\nclass User\n{\n    private int $id;\n\n    protected readonly ?string $name;\n\n    public function __construct(‸int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Contains("(private int $id,"),
            ),
            (
                "<?php\nclass User\n{\n    private int $id;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id‸, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Contains("(private int $id,"),
            ),
            (
                "<?php\n‸class User\n{\n    private int $id;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Absent,
            ),
            (
                "<?php\nclass User\n{\n    private int $id;\n\n    protected readonly ?string $name;\n\n    public function‸ __construct(int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Absent,
            ),
            (
                "<?php\nclass User\n{\n    private int $id;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id, ?string $name = null)\n    {\n        $this->id‸ = $id;\n        $this->name = $name;\n    }\n}\n",
                Absent,
            ),
            (
                "<?php\ntrait T { ‸var $x; function __construct($x) { $this->x = $x; } }",
                Text("<?php\ntrait T { function __construct(public $x) {} }"),
            ),
            (
                "<?php\nclass A { private $x; function __construct($x) { $this->x = $x; } function f() { return new class(1) { ‸private $x; function __construct($x) { $this->x = $x; f(); } }; } }",
                Text(
                    "<?php\nclass A { private $x; function __construct($x) { $this->x = $x; } function f() { return new class(1) { function __construct(private $x) { f(); } }; } }",
                ),
            ),
            (
                "<?php\nclass A\n{\n    /**\n     * @var int[]\n     */\n    #[Id]\n    private array $x‸;\n\n    private int $y;\n\n    public function __construct(array $x, int $y)\n    {\n        $this->x = $x;\n        $this->y = $y;\n    }\n}",
                Text(
                    "<?php\nclass A\n{\n    private int $y;\n\n    public function __construct(\n        /**\n         * @var int[]\n         */\n        #[Id]\n        private array $x,\n        int $y,\n    ) {\n        $this->y = $y;\n    }\n}",
                ),
            ),
            (
                "<?php\nclass A\n{\n    /** @var int[] */\n    private array $x‸;\n\n    public function __construct(\n        #[Tag] array $x,\n        int $y,\n    ) {\n        f();\n        $this->x = $x;\n    }\n}",
                Text(
                    "<?php\nclass A\n{\n    public function __construct(\n        /** @var int[] */\n        #[Tag] private array $x,\n        int $y,\n    ) {\n        f();\n    }\n}",
                ),
            ),
            (
                "<?php\nclass A {\n    /** Y. */\n    private $y;\n\n    /** X. */\n    private $x‸;\n\n    /** New. */\n    function __construct($x, $y) {\n        $this->x = $x;\n        $this->y = $y;\n    }\n}",
                Text(
                    "<?php\nclass A {\n    /** Y. */\n    private $y;\n\n    /** New. */\n    function __construct(\n        /** X. */\n        private $x,\n        $y,\n    ) {\n        $this->y = $y;\n    }\n}",
                ),
            ),
            ("<?php\nclass A { /** X. */ private $x‸; /** Y. */ function __construct($x) { $this->x = $x; } }", Absent),
            (
                "<?php\nclass A {\n    /** Id. */\n    private $x‸;\n    function __construct(\n        $x, // the id\n        $y // the name\n    ) { $this->x = $x; }\n}",
                Text(
                    "<?php\nclass A {\n    function __construct(\n        /** Id. */\n        private $x, // the id\n        $y // the name\n    ) {}\n}",
                ),
            ),
            (
                "<?php\nclass A {\n    /** Id. */\n    private $x‸;\n    function __construct($x, /* c */) { $this->x = $x; }\n}",
                Absent,
            ),
            (
                "<?php\nclass A {\n    /** Id. */\n    private $x‸;\n    function __construct(/* c */ $x) { $this->x = $x; }\n}",
                Absent,
            ),
            (
                "<?php\nclass A {\n    #[D('a\n    b')]\n    private $x‸;\n    function __construct($x) { $this->x = $x; }\n}",
                Text(
                    "<?php\nclass A {\n    function __construct(\n        #[D('a\n    b')]\n        private $x,\n    ) {}\n}",
                ),
            ),
            ("<?php\nclass A { private $x‸; function __construct($x) /* c */ { $this->x = $x; } }", Absent),
            (
                "<?php\nclass A {\n    private $y; /* seconds */\n    private $x‸;\n    function __construct($x) { $this->x = $x; }\n}",
                Absent,
            ),
            (
                "<?php\nclass A { private int $x‸; function __construct(#[Tag] int $x = 1 + 2, ...$r) { $this->x = $x; } }",
                Contains("__construct(#[Tag] private int $x = 1 + 2, ...$r) {"),
            ),
            (
                "<?php\nclass A { private ?Foo $x‸; function __construct(null|foo $x) { $this->x = $x; } }",
                Contains("__construct(private null|foo $x) {"),
            ),
            (
                "<?php\nclass A { private A|B $x‸; function __construct(B | A $x) { $this->x = $x; } }",
                Contains("__construct(private B | A $x) {"),
            ),
            ("<?php\nclass A { private $x‸; function __construct(int $x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private int $x‸; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private ?int $x‸; function __construct(int $x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private int $x‸; function __construct(int $x = null) { $this->x = $x; } }", Absent),
            (
                "<?php\nclass A { private ?int $x‸; function __construct(int $x = null) { $this->x = $x; } }",
                Contains("__construct(private ?int $x = null) {"),
            ),
            (
                "<?php\nclass A { private int|null $x‸; function __construct(int $x = NULL) { $this->x = $x; } }",
                Contains("__construct(private int|null $x = NULL) {"),
            ),
            (
                "<?php\nclass A { private ?int $x‸; function __construct(int $x = /* none */ \\null) { $this->x = $x; } }",
                Contains("__construct(private ?int $x = /* none */ \\null) {"),
            ),
            (
                "<?php\nclass A { private mixed $x‸; function __construct(mixed $x = null) { $this->x = $x; } }",
                Contains("__construct(private mixed $x = null) {"),
            ),
            ("<?php\nclass A { private $x‸ = 1; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸, $y; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private static $x‸; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { final protected $x‸; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { public $x‸ { get => 1; } function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; // seconds\n function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { // seconds\nprivate $x‸; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private /* c */ $x‸; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct(&$x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct(...$x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct(private $x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($y) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) {  } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x = $y; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x = &$x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x ??= $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x = trim($x); } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x[] = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $that->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->$x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { if ($y) { $this->x = $x; } } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->y = $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x = $x; // why\n } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { // why\n$this->x = $x; } }", Absent),
            ("<?php\nabstract class A { ‸private $x; abstract function __construct($x); }", Absent),
            ("<?php\nclass A { ‸private $x; function f($x) { $this->x = $x; } }", Absent),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $this->y = $x; $this->x = $x; } }",
                Contains("__construct(private $x, $y) {"),
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $this->y = new Foo($x->a()); $this->x = $x; } }",
                Contains("__construct(private $x, $y) {"),
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { if ($x < 0 || !$x) { throw new E(\"Bad $x\"); } $this->x = $x; } }",
                Contains("__construct(private $x, $y) {"),
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $f = function () { return 1; }; $this->x = $x; } }",
                Contains("__construct(private $x, $y) {"),
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { strlen($y); $this->x = $x; } }",
                Contains("__construct(private $x, $y) {"),
            ),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $x = trim($x); $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $x ??= 1; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $x++; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { --$x; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $x[] = 1; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { [$x] = $y; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $z = &$x; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { sort($x); $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { unset($x); $this->x = $x; } }", Absent),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { foreach ($y as $x) {} $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $f = function () use (&$x) {}; $this->x = $x; } }",
                Absent,
            ),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { extract($y); $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $$y = 1; $this->x = $x; } }", Absent),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { require 'boot.php'; $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { if (isset($this->x)) { f(); } $this->x = $x; } }",
                Absent,
            ),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->init(); $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { self::boot(); $this->x = $x; } }", Absent),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { Base::__construct(); $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { parent::__construct(); $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $this->y = new Foo($x); $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { register($this); $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $n = $this->{$y}; $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { if ($y) { return; } $this->x = $x; } }",
                Absent,
            ),
            ("<?php\nclass A { ‸private $x function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { ‸private $x; function __construct($x, ) { $this->x = $x; $y = ; } }", Absent),
            ("<?php\nclass A { ‸private $x; }", Absent),
            ("<?php\n?><script>class A { ‸x; constructor(x) { this.x = x; } }</script>", Absent),
        ],
    );
}

#[test]
fn closures_and_arrow_functions() {
    check(
        "Convert ",
        &[
            ("<?php $f = ‸function ($x) {\n    return $x + 1;\n};", Text("<?php $f = fn($x) => $x + 1;")),
            ("<?php $f = ‸fn($x) => $x + 1;", Text("<?php $f = function ($x) {\n    return $x + 1;\n};")),
            (
                "<?php $a = $b = 1;\n$f = static ‸function &(A|B $x, int ...$r) use ($a, $b): ?int {\n    return $a + $x + $b;\n};",
                Text("<?php $a = $b = 1;\n$f = static fn&(A|B $x, int ...$r): ?int => $a + $x + $b;"),
            ),
            (
                "<?php $a = $b = 1;\n$f = static ‸fn&(A|B $x, int ...$r): ?int => $a + $x + $b;",
                Text(
                    "<?php $a = $b = 1;\n$f = static function &(A|B $x, int ...$r) use ($a, $b): ?int {\n    return $a + $x + $b;\n};",
                ),
            ),
            (
                "<?php array_map(‸function ($x) use ($y, $z,) { return $x * $y; }, $l);",
                Text("<?php array_map(fn($x) => $x * $y, $l);"),
            ),
            ("<?php $f = FUNCTION‸($x){return($x);};", Text("<?php $f = fn($x) => ($x);")),
            (
                "<?php $f = function ($x) ‸{ return function ($y) use ($x) { return $x . $y; }; };",
                Text("<?php $f = fn($x) => function ($y) use ($x) { return $x . $y; };"),
            ),
            (
                "<?php $f = function ($x) { return function ($y) u‸se ($x) { return $x . $y; }; };",
                Text("<?php $f = function ($x) { return fn($y) => $x . $y; };"),
            ),
            ("<?php $f = function ($x) { return function ($y) use ($x) { return $x ‸+ $y; }; };", Absent),
            ("<?php $f = fn($x) => $x ‸+ 1;", Absent),
            (
                "<?php \n    $q = f(‸function ($x) {\n        return $x\n            ->a('\n        text')\n\n            ->b();\n    });",
                Text("<?php \n    $q = f(fn($x) => $x\n        ->a('\n        text')\n\n        ->b());"),
            ),
            (
                "<?php \n    $q = f(‸fn($x) => $x\n        ->a('\n        text')\n\n        ->b());",
                Text(
                    "<?php \n    $q = f(function ($x) {\n        return $x\n            ->a('\n        text')\n\n            ->b();\n    });",
                ),
            ),
            ("<?php $f = ‸fn() => [1, function () { ?>\n<b>\n<?php }];", Contains("?>\n<b>\n<?php }];\n};")),
            (
                "<?php $f = ‸fn($x) =>\n    $x\n        ->a();",
                Text("<?php $f = function ($x) {\n    return $x\n        ->a();\n};"),
            ),
            (
                "<?php function g($n) { return ‸fn($l) => preg_match('/x/', $l, $m) ? $m[$n] : null; }",
                Contains(") use ($n)"),
            ),
            ("<?php function g($a) { return ‸fn() => $a . $this->x . $_GET['a'] . A::$s; }", Contains(") use ($a)")),
            ("<?php class A { function g($a) { return ‸fn() => $a; } }", Contains(") use ($a)")),
            ("<?php function g() { return fn($a) => ‸fn($b) => $a + $b; }", Contains(") use ($a)")),
            (
                "<?php $f = function ($a) use ($c) { return ‸fn() => $a + $c + $d; }; $d = 1;",
                Contains(") use ($a, $c)"),
            ),
            ("<?php $m = 'a'; $n = 'b'; $f = ‸fn($x) => A::$m($x) + A::$n;", Contains(") use ($m)")),
            ("<?php function g($o, $p) { return ‸fn() => $o::$$p; }", Contains(") use ($o, $p)")),
            ("<?php function g($_DB) { return ‸fn() => <<<X\n $_DB\nX; }", Contains(") use ($_DB)")),
            ("<?php function g() { $x = \"${_GET['a']}\"; return ‸fn() => \"${_GET['a']}\"; }", Lacks(") use (")),
            ("<?php function g() { $x = f(‸fn() => $x); }", Lacks(") use (")),
            ("<?php function g() { [$x, $y] = [‸fn() => $x, 1]; }", Lacks(") use (")),
            ("<?php function g() { $x = f($y = 1, ‸fn() => $y); }", Contains(") use ($y)")),
            ("<?php function g($i) { $x[$i] = ‸fn() => $i; }", Contains(") use ($i)")),
            ("<?php function g() { $f = ‸fn($x) => $x instanceof $c; $c = 1; }", Lacks(") use (")),
            ("<?php function g() { $f = ‸fn($x) => $f; }", Lacks(") use (")),
            (
                "<?php function g() { foreach ([1] as $i) { $f = ‸fn() => $c + $i; $c = 1; } }",
                Contains(") use ($c, $i)"),
            ),
            ("<?php function g() { $s = <<<X\n \\$later\n X; $f = ‸fn() => $later ?? 1; }", Lacks(") use (")),
            (
                "<?php function g($l) { $a = array_map(fn($s) => preg_match('/x/', $s, $m) ? $m[1] : null, $l); return array_map(‸fn($s) => preg_match('/x/', $s, $m) ? $m[1] : null, $a); }",
                Lacks(") use ("),
            ),
            ("<?php function g() { return fn() => [$m = 1, ‸fn() => $m]; }", Contains(") use ($m)")),
            ("<?php $f = ‸fn($i) => $i . $suffix;", Absent),
            ("<?php $f = ‸function ($i) { return $i . $suffix; };", Absent),
            ("<?php function g($data) { extract($data); return ‸fn($i) => $i . $suffix; }", Absent),
            ("<?php function g($n) { f($$n, `ls`); return ‸fn($i) => $i . $suffix; }", Absent),
            ("<?php function g($n) { $$n = 1; return ‸fn($i) => $i . $suffix; }", Absent),
            ("<?php function g() { require 'a.php'; return ‸fn($i) => $i . $suffix; }", Absent),
            ("<?php function g($data) { extract($data); return ‸fn($i) => $i . $data; }", Contains(") use ($data)")),
            (
                "<?php class A { public $a { get { $w = 1; return $w; } set { $this->f = ‸fn() => $w ?? $value; } } }",
                Contains(") use ($value)"),
            ),
            ("<?php class A { public $a { get => f(‸fn() => $value ?? 1); } }", Lacks(") use (")),
            (
                "<?php class A { public $a { get { $w = 1; return $w; } set(int $v) { $this->f = ‸fn() => $v ?? $value; } } }",
                Contains(") use ($v)"),
            ),
            (
                "<?php class A { public $a { get { $w = 1; return $w; } set => f(‸fn() => $value); } }",
                Contains(") use ($value)"),
            ),
            ("<?php $a = $b = $c = 1;\n$f = ‸fn($p) => \"$a {$b[1]} ${c} \\$p\";", Contains(") use ($a, $b, $c)")),
            ("<?php $a = $b = $c = 1;\n$f = ‸fn($p) => \"${c[1]}\";", Contains(") use ($c)")),
            (
                "<?php $a = $b = $c = 1;\n$f = ‸fn($p) => <<<X\n  $a {$b->c} {$_GET['x']}\n  X;",
                Contains(") use ($a, $b)"),
            ),
            ("<?php $a = $b = $c = 1;\n$f = ‸fn($p) => <<<'X'\n  $a\n  X;", Lacks(") use (")),
            ("<?php $a = $b = $c = 1;\n$f = ‸fn($p) => `ls $a`;", Contains(") use ($a)")),
            (
                "<?php $a = $b = $c = 1;\n$f = ‸fn($p) => function ($b) use (&$a) { $c = 1; return $c; };",
                Contains(") use ($a)"),
            ),
            ("<?php $a = $b = $c = 1;\n$f = ‸fn($p) => fn($a) => $a + $b;", Contains(") use ($b)")),
            (
                "<?php $a = $b = $c = 1;\n$f = ‸fn($p) => new class($a) { public $b = 1; function f($c) { return $c; } };",
                Contains(") use ($a)"),
            ),
            ("<?php $f = ‸fn() => throw new E();", Text("<?php $f = function () {\n    throw new E();\n};")),
            ("<?php $f = ‸fn(): never => exit(1);", Text("<?php $f = function (): never {\n    exit(1);\n};")),
            ("<?php $f = ‸function () { return; };", Absent),
            ("<?php $f = ‸function () {};", Absent),
            ("<?php $f = ‸function () { f(); return 1; };", Absent),
            ("<?php $f = ‸function () { return 1; return 2; };", Absent),
            ("<?php $f = ‸function () { // why\n return 1; };", Absent),
            ("<?php $f = ‸function () { return 1; /* why */ };", Absent),
            ("<?php $f = ‸function () { return 1 /* why */; };", Absent),
            ("<?php $f = ‸function () /* why */ { return 1; };", Absent),
            ("<?php $f = ‸function () { ?> x <?php return 1; };", Absent),
            ("<?php $f = ‸function () use (&$a) { return $a; };", Absent),
            ("<?php $f = ‸function () use ($a) { return compact('a'); };", Absent),
            ("<?php $f = ‸function () use ($a, $n) { return $$n; };", Absent),
            ("<?php $f = ‸function () use ($a) { return include 'a.php'; };", Absent),
            ("<?php $f = ‸function () use ($a) { return require_once 'a.php'; };", Absent),
            ("<?php $f = ‸function () use ($a, $n) { return \"${$n}\"; };", Absent),
            ("<?php $f = ‸function () use ($a) { return \"${'a'}\"; };", Absent),
            ("<?php $f = ‸function () use ($a, $n) { return \"${$n} ${a}\"; };", Absent),
            ("<?php $f = ‸function () use ($a) { return compact('a') . `ls`; };", Absent),
            ("<?php $f = ‸function ($x) use (\n  $a, // why\n  $b\n) { return $x + $a; };", Absent),
            ("<?php $f = ‸function () use ($a, $n) { return <<<X\n  {$$n}\n  X; };", Absent),
            ("<?php ?><script>a.map(‸function (x) { return x + 1; });</script>", Absent),
            ("<?php ‸function f() { return 1; }", Absent),
            ("<?php class A { ‸function f() { return 1; } }", Absent),
            ("<?php $f = '‸function () { return 1; }';", Absent),
            ("<?php $a = 1; $f = ‸function () { return isset($a); };", Absent),
            ("<?php $a = 1; $f = ‸function () { return <<<X\n  $a\n  X; };", Absent),
            (
                "<?php function g() { return ‸function ($l) { return preg_match('/x/', $l, $m) ? $m[1] : null; }; }",
                Text("<?php function g() { return fn($l) => preg_match('/x/', $l, $m) ? $m[1] : null; }"),
            ),
            ("<?php $f = ‸function () { return 1; } and g();", Absent),
            ("<?php $x = $a |> ‸function ($x) { return $x; };", Absent),
            ("<?php $x = $a |> /* c */ ‸function ($x) { return $x; };", Absent),
            ("<?php $x = $a |> // c\n  # d\n  ‸function ($x) { return $x; };", Absent),
            ("<?php $x = new #[T(‸static function () { return 1; })] class {};", Absent),
            ("<?php $x = $a |> ‸fn($x) => $x |> g(...);", Absent),
            ("<?php class A { public $f = ‸static function () { return 1; }; }", Absent),
            ("<?php class A { const F = ‸static function () { return 1; }; }", Absent),
            ("<?php function g($f = ‸static function () { return 1; }) {}", Absent),
            ("<?php class A { function __construct(private $f = ‸static function () { return 1; }) {} }", Absent),
            ("<?php #[T(‸static function () { return 1; })] function g() {}", Absent),
            ("<?php $x = (‸function () { return 1; })();", Text("<?php $x = (fn() => 1)();")),
            ("<?php $x = $c ? ‸function () { return 1; } : 2;", Text("<?php $x = $c ? fn() => 1 : 2;")),
            ("<?php $x = g(default: ‸fn() => 1);", Text("<?php $x = g(default: function () {\n    return 1;\n});")),
            ("<?php $f = ‸fn() => 1 and g();", Text("<?php $f = function () {\n    return 1 and g();\n};")),
            ("<?php $x = $c ?? ‸function () { return 1; };", Text("<?php $x = $c ?? fn() => 1;")),
            ("<?php $f = ‸function () { return 1; ", Absent),
            ("<?php $f = ‸function ( { return 1; };", Absent),
            ("<?php $f = ‸fn($x) => ;", Absent),
            (
                "<?php f(‸fn($t) => Str::match('a'.g('b', 'c').'d', $t));",
                Text("<?php f(function ($t) {\n    return Str::match('a'.g('b', 'c').'d', $t);\n});"),
            ),
            (
                "<?php f(‸function ($t) { return Str::match('a', $t); });",
                Text("<?php f(fn($t) => Str::match('a', $t));"),
            ),
        ],
    );
}

#[test]
fn an_if_inverts() {
    check(
        "Invert if statement",
        &[
            (
                "<?php ‸if ($ok) { // yes\n    a('}');\n} else {\n    b(<<<X\n  }\n  X);\n} // end if\nc();",
                Text("<?php if (!$ok) {\n    b(<<<X\n  }\n  X);\n} else { // yes\n    a('}');\n} // end if\nc();"),
            ),
            ("<?php ‸if ($ok) { a(); } else { b(); }", Text("<?php if (!$ok) { b(); } else { a(); }")),
            ("<?php ‸if (!$ok) { a(); } else { b(); }", Text("<?php if ($ok) { b(); } else { a(); }")),
            ("<?php ‸if (! $ok) { a(); } else { b(); }", Text("<?php if ($ok) { b(); } else { a(); }")),
            ("<?php ‸if (!!$ok) { a(); } else { b(); }", Text("<?php if (!$ok) { b(); } else { a(); }")),
            ("<?php ‸if (!($a < $b)) { a(); } else { b(); }", Text("<?php if ($a < $b) { b(); } else { a(); }")),
            ("<?php ‸if (true) { a(); } else { b(); }", Text("<?php if (false) { b(); } else { a(); }")),
            ("<?php ‸if (FALSE) { a(); } else { b(); }", Text("<?php if (TRUE) { b(); } else { a(); }")),
            ("<?php ‸if ($a === null) { a(); } else { b(); }", Text("<?php if ($a !== null) { b(); } else { a(); }")),
            ("<?php ‸if ($a != 1) { a(); } else { b(); }", Text("<?php if ($a == 1) { b(); } else { a(); }")),
            ("<?php ‸if ($a <> 1) { a(); } else { b(); }", Text("<?php if ($a == 1) { b(); } else { a(); }")),
            ("<?php ‸if ($a < $b) { a(); } else { b(); }", Text("<?php if (!($a < $b)) { b(); } else { a(); }")),
            ("<?php ‸if ($a <=> $b) { a(); } else { b(); }", Text("<?php if (!($a <=> $b)) { b(); } else { a(); }")),
            (
                "<?php ‸if ($a instanceof B) { a(); } else { b(); }",
                Text("<?php if (!$a instanceof B) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!$a instanceof B) { a(); } else { b(); }",
                Text("<?php if ($a instanceof B) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($row = next_row()) { a(); } else { b(); }",
                Text("<?php if (!($row = next_row())) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!$row = next_row()) { a(); } else { b(); }",
                Text("<?php if ($row = next_row()) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a ?? false) { a(); } else { b(); }",
                Text("<?php if (!($a ?? false)) { b(); } else { a(); }"),
            ),
            ("<?php ‸if ($a ?: $b) { a(); } else { b(); }", Text("<?php if (!($a ?: $b)) { b(); } else { a(); }")),
            ("<?php ‸if ($a xor $b) { a(); } else { b(); }", Text("<?php if (!($a xor $b)) { b(); } else { a(); }")),
            ("<?php ‸if (~$a) { a(); } else { b(); }", Text("<?php if (!(~$a)) { b(); } else { a(); }")),
            ("<?php ‸if ((bool) $a) { a(); } else { b(); }", Text("<?php if (!(bool) $a) { b(); } else { a(); }")),
            (
                "<?php ‸if (isset($a['x'], $b)) { a(); } else { b(); }",
                Text("<?php if (!isset($a['x'], $b)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($this->a?->b()[0]) { a(); } else { b(); }",
                Text("<?php if (!$this->a?->b()[0]) { b(); } else { a(); }"),
            ),
            ("<?php ‸if (Foo::$bar) { a(); } else { b(); }", Text("<?php if (!Foo::$bar) { b(); } else { a(); }")),
            (
                "<?php ‸if (\\App\\DEBUG) { a(); } else { b(); }",
                Text("<?php if (!\\App\\DEBUG) { b(); } else { a(); }"),
            ),
            ("<?php ‸if (@f()) { a(); } else { b(); }", Text("<?php if (!(@f())) { b(); } else { a(); }")),
            ("<?php ‸if (($a === $b)) { a(); } else { b(); }", Text("<?php if (($a !== $b)) { b(); } else { a(); }")),
            ("<?php ‸if ($a && !$b) { a(); } else { b(); }", Text("<?php if (!$a || $b) { b(); } else { a(); }")),
            (
                "<?php ‸if ($a || $b || $c) { a(); } else { b(); }",
                Text("<?php if (!$a && !$b && !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a && $b || $c) { a(); } else { b(); }",
                Text("<?php if ((!$a || !$b) && !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a || $b && $c) { a(); } else { b(); }",
                Text("<?php if (!$a && (!$b || !$c)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (($a || $b) && $c) { a(); } else { b(); }",
                Text("<?php if ((!$a && !$b) || !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a and $b or $c) { a(); } else { b(); }",
                Text("<?php if ((!$a or !$b) and !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a && $b OR $c) { a(); } else { b(); }",
                Text("<?php if (!$a || !$b AND !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a || $b and $c) { a(); } else { b(); }",
                Text("<?php if (!$a && !$b or !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a !== null && ($b = $a->f()) !== null) { a(); } else { b(); }",
                Text("<?php if ($a === null || ($b = $a->f()) === null) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a && $b = f()) { a(); } else { b(); }",
                Text("<?php if (!$a || !($b = f())) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!$a == $b && $c) { a(); } else { b(); }",
                Text("<?php if (!$a != $b || !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!($a ?? $b) && $c) { a(); } else { b(); }",
                Text("<?php if (($a ?? $b) || !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a // first\n  && $b # second\n) { a(); } else { b(); }",
                Text("<?php if (!$a // first\n  || !$b # second\n) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!($a // why\n)) { a(); } else { b(); }",
                Text("<?php if (($a // why\n)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!/* why */($a)) { a(); } else { b(); }",
                Text("<?php if (/* why */($a)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a and!isset($b)) { a(); } else { b(); }",
                Text("<?php if (!$a or isset($b)) { b(); } else { a(); }"),
            ),
            ("<?php ‸if ($a OR!\\f()) { a(); } else { b(); }", Text("<?php if (!$a AND \\f()) { b(); } else { a(); }")),
            (
                "<?php if ($a) { x(); } else‸if ($b) { y(); } else { z(); }",
                Text("<?php if ($a) { x(); } elseif (!$b) { z(); } else { y(); }"),
            ),
            (
                "<?php if ($a) { x(); } else ‸if ($b) { y(); } else { z(); }",
                Text("<?php if ($a) { x(); } else if (!$b) { z(); } else { y(); }"),
            ),
            (
                "<?php ‸if ($a): ?>\n<b><?= $a ?></b>\n<?php else: ?>\n<i></i>\n<?php endif; ?>",
                Text("<?php if (!$a): ?>\n<i></i>\n<?php else: ?>\n<b><?= $a ?></b>\n<?php endif; ?>"),
            ),
            ("<?php ‸if ($a): ?>b<?php else:x();endif;", Text("<?php if (!$a):x(); else: ?>b<?php endif;")),
            (
                "<?php ‸if ($a): x(); else: if ($b) y(); else z(); endif;",
                Text("<?php if (!$a): if ($b) y(); else z(); else: x(); endif;"),
            ),
            (
                "<?php ‸if ($a)\n    return 1;\nelse\n    throw new E();",
                Text("<?php if (!$a)\n    throw new E();\nelse\n    return 1;"),
            ),
            ("<?php ‸if ($a)$b();else$c();", Text("<?php if (!$a)$c();else $b();")),
            ("<?php ‸if ($a)été();else$b();", Text("<?php if (!$a)$b();else été();")),
            ("<?php ‸if ($a) { x(); }", Absent),
            ("<?php ‸if ($a) { x(); } elseif ($b) { y(); } else { z(); }", Absent),
            ("<?php ‸if ($a) { x(); } else if ($b) { y(); } else { z(); }", Absent),
            ("<?php ‸if ($a) x(); else { y(); }", Absent),
            ("<?php ‸if ($a) x(); else foreach ($b as $c) if ($c) y();", Absent),
            ("<?php ‸if ($a) echo 1; else echo 2 ?>", Absent),
            ("<?php ‸if ($a): x(); else: if ($b) { y(); } endif;", Absent),
            ("<?php ‸if ($a): x(); else: foreach ($b as $c) if ($c) y(); endif;", Absent),
            ("<?php ‸if ($a): x(); else: if ($b) y(); else if ($c) z(); endif;", Absent),
            ("<?php ‸if ($a) { x(); } // cached\nelse { y(); }", Absent),
            ("<?php ‸if ($a) // cached\n{ x(); } else { y(); }", Absent),
            ("<?php ‸if ($a) return 1; else return 2; # computed", Absent),
            ("<?php ‸if ($a): x(); else: y(); // computed\nendif;", Absent),
            ("<?php ‸if ($a): x(); else:\n  y();\n  // about y\nendif;", Absent),
            ("<?php ‸if ($a): x(); else:\n  /* nothing to do */\nendif;", Absent),
            ("<?php i‸f ($a) {} else {}", Contains("")),
            ("<?php if ($a‸) {} else {}", Contains("")),
            ("<?php if ($a)‸ {} else {}", Contains("")),
            ("<?php if ($a)‸{} else {}", Contains("")),
            ("<?php if ($a) {‸} else {}", Absent),
            ("<?php if ($a) {} el‸se {}", Absent),
            ("<?php if ($a) { x‸(); } else {}", Absent),
            ("<?php if (f(function () { return 1‸; })) {} else {}", Absent),
            ("<?php if ($a): x‸(); else: endif;", Absent),
            ("<?php ‸if ($a {} else {}", Absent),
            ("<?php ‸if () {} else {}", Absent),
            ("<?php ‸if ($a &&) {} else {}", Absent),
            ("<?php ‸if ($a) {} else {", Absent),
            ("<?php ‸if (@$a && $b) { a(); } else { b(); }", Text("<?php if (!(@$a) || !$b) { b(); } else { a(); }")),
            (
                "<?php ‸if (new A && $b) { a(); } else { b(); }",
                Text("<?php if (!(new A) || !$b) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a || clone $b && $c) { a(); } else { b(); }",
                Text("<?php if (!$a && (!(clone $b) || !$c)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!@$a['x'] || $b) { a(); } else { b(); }",
                Text("<?php if (@$a['x'] && !$b) { b(); } else { a(); }"),
            ),
            ("<?php ‸if (!print $a and $b) { a(); } else { b(); }", Absent),
            ("<?php ‸if (!yield $a OR $b) { a(); } else { b(); }", Absent),
            (
                "<?php ‸if (yield $k => $a === $b) { a(); } else { b(); }",
                Text("<?php if (!(yield $k => $a === $b)) { b(); } else { a(); }"),
            ),
            ("<?php ‸if (!yield $k => $a && $b) { a(); } else { b(); }", Absent),
            (
                "<?php ‸if (yield $a and $b) { a(); } else { b(); }",
                Text("<?php if (!(yield $a and $b)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ((yield $a) && $b) { a(); } else { b(); }",
                Text("<?php if (!(yield $a) || !$b) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ((@$a) && new A()) { a(); } else { b(); }",
                Text("<?php if (!(@$a) || !(new A())) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a) { Foo::list(); f(default: 1); } else { y(); }",
                Text("<?php if (!$a) { y(); } else { Foo::list(); f(default: 1); }"),
            ),
        ],
    );
}

#[test]
fn a_project_on_an_older_php_is_not_offered_newer_syntax() {
    let titles = |marked: &str, level| -> Vec<String> {
        let titles = at_caret(marked, Some(level)).1.into_iter().map(|i| i.title.into_owned());
        titles.filter(|t| t.starts_with("Convert ")).collect()
    };
    let closure = "<?php $f = ‸function ($x) { return $x; };";
    assert_eq!(titles(closure, "7.4"), ["Convert closure to arrow function"]);
    assert!(titles(closure, "7.3").is_empty());
    let class = "<?php class A { private int $x‸; function __construct(int $x) { $this->x = $x; } }";
    assert_eq!(titles(class, "8.0"), ["Convert to promoted property"]);
    assert!(titles(class, "7.4").is_empty());
}

#[test]
fn list_syntax_is_short_and_traditional() {
    check(
        "Convert to short list syntax",
        &[
            ("<?php ‸list($a, $b) = $x;", Text("<?php [$a, $b] = $x;")),
            ("<?php $a = ‸list($b) = $x;", Text("<?php $a = [$b] = $x;")),
            ("<?php $a = list(‸$b) = $x;", Text("<?php $a = [$b] = $x;")),
            ("<?php $a = ‸list ($b) = $x;", Text("<?php $a = [$b] = $x;")),
            ("<?php ‸LIST($a, $b) = $x;", Text("<?php [$a, $b] = $x;")),
            ("<?php ‸List ($a) = $x;", Text("<?php [$a] = $x;")),
            ("<?php ‸list('a' => $a, 'b' => $b) = $x;", Text("<?php ['a' => $a, 'b' => $b] = $x;")),
            ("<?php ‸list(&$a, &$b) = $x;", Text("<?php [&$a, &$b] = $x;")),
            ("<?php ‸list($a, $b,) = $x;", Text("<?php [$a, $b,] = $x;")),
            ("<?php ‸list(, $b) = $x;", Text("<?php [, $b] = $x;")),
            ("<?php ‸list($a, &$b, &$c, $d) = $x;", Text("<?php [$a, &$b, &$c, $d] = $x;")),
            ("<?php ‸list(&$a, &$b, list($c)) = $x;", Text("<?php [&$a, &$b, [$c]] = $x;")),
            ("<?php ‸list(&$a, &$b, 'k' => $c) = $x;", Text("<?php [&$a, &$b, 'k' => $c] = $x;")),
            ("<?php foreach ($xs as ‸list(&$a, &$b)) {}", Text("<?php foreach ($xs as [&$a, &$b]) {}")),
            ("<?php ‸list(&$a, &$b, $c 2) = $x;", Absent),
            ("<?php ‸list(&$a, &$b, [$c 2]) = $x;", Absent),
            ("<?php ‸list($a, list($b, $c)) = $x;", Text("<?php [$a, [$b, $c]] = $x;")),
            ("<?php ‸list('a' => list($b)) = $x;", Text("<?php ['a' => [$b]] = $x;")),
            ("<?php list($a, ‸list($b, $c)) = $x;", Text("<?php [$a, [$b, $c]] = $x;")),
            (
                "<?php ‸list(\n    'a' => $a, // first\n    $b,\n) = $x;",
                Text("<?php [\n    'a' => $a, // first\n    $b,\n] = $x;"),
            ),
            ("<?php $a = ‸list /* ids */ ($b) = $x;", Text("<?php $a = /* ids */ [$b] = $x;")),
            ("<?php $a = ‸list // ids\n($b) = $x;", Text("<?php $a = // ids\n[$b] = $x;")),
            ("<?php ‸list(/* ids */ $a, $b /* end */) = $x;", Text("<?php [/* ids */ $a, $b /* end */] = $x;")),
            ("<?php foreach ($xs as ‸list($a, $b)) {}", Text("<?php foreach ($xs as [$a, $b]) {}")),
            ("<?php foreach ($xs as $k => ‸list($a, $b)) {}", Text("<?php foreach ($xs as $k => [$a, $b]) {}")),
            ("<?php foreach ($xs as $k => ‸list($a, list($b))) {}", Text("<?php foreach ($xs as $k => [$a, [$b]]) {}")),
            ("<?php $a = ‸list($b) = $x;", Text("<?php $a = [$b] = $x;")),
            ("<?php $a = l‸ist($b) = $x;", Text("<?php $a = [$b] = $x;")),
            ("<?php $a = list‸($b) = $x;", Text("<?php $a = [$b] = $x;")),
            ("<?php $a = list(‸$b) = $x;", Text("<?php $a = [$b] = $x;")),
            ("<?php $a = list ‸($b) = $x;", Text("<?php $a = [$b] = $x;")),
            ("<?php $a = list($‸b) = $x;", Absent),
            ("<?php $a = list($b‸) = $x;", Absent),
            ("<?php $a =‸ list($b) = $x;", Absent),
            ("<?php $a = [ $‸b] = $x;", Absent),
            ("<?php $a = [$b‸] = $x;", Absent),
            ("<?php $a =‸ [$b] = $x;", Absent),
            ("<?php $a = ‸[1, 2];", Absent),
            ("<?php $a = [‸1, 2];", Absent),
            ("<?php return ‸[$a];", Absent),
            ("<?php foo(‸[$a]);", Absent),
            ("<?php $a = [‸[$b]];", Absent),
            ("<?php $a = ‸list($b);", Absent),
            ("<?php $a = list(‸$b);", Absent),
            ("<?php ‸list($a);", Absent),
            ("<?php echo ‸list($a);", Absent),
            ("<?php foo(‸list($a));", Absent),
            ("<?php $a = ‸list($b) + $c;", Absent),
            ("<?php ‸list($a) == $x;", Absent),
            ("<?php ‸list($a) .= $x;", Absent),
            ("<?php ‸list($a) += $x;", Absent),
            ("<?php ‸list($a) ??= $x;", Absent),
            ("<?php ‸[$a];", Absent),
            ("<?php echo ‸[$a];", Absent),
            ("<?php foo(‸[$a]);", Absent),
            ("<?php $a = ‸[$b] + $c;", Absent),
            ("<?php ‸[$a] == $x;", Absent),
            ("<?php ‸[$a] .= $x;", Absent),
            ("<?php ‸[$a] += $x;", Absent),
            ("<?php $a = fn() => ‸[$b];", Absent),
            ("<?php function f($a = ‸[$b]) {}", Absent),
            ("<?php class A { public $p = ‸[$a]; }", Absent),
            ("<?php foreach (‸[$a] as $b) {}", Absent),
            ("<?php foreach (‸list($a) as $b) {}", Absent),
            ("<?php foreach ($xs as ‸list($a) => $b) {}", Absent),
            ("<?php $a = [‸list($b)];", Absent),
            ("<?php $a = array(‸list($b));", Absent),
            ("<?php $a = array(‸[$b]);", Absent),
            ("<?php ‸list($a)[0] = $x;", Absent),
            ("<?php ‸[$a][0] = $x;", Absent),
            ("<?php Foo::‸list($a);", Absent),
            ("<?php $a = Foo::‸list($b);", Absent),
            ("<?php $a = Foo::‸list($b) = $c;", Absent),
            ("<?php $o->‸list($a);", Absent),
            ("<?php $o?->‸list($a);", Absent),
            ("<?php \\‸list($a);", Absent),
            ("<?php function ‸list($a) {}", Absent),
            ("<?php new ‸list($a);", Absent),
            ("<?php Foo::\n    ‸list($a);", Absent),
            ("<?php Foo::/* c */‸list($a);", Absent),
            ("<?php Foo:: // c\n  # d\n  ‸list($a);", Absent),
            ("<?php $o-> /* c */ ‸list($a);", Absent),
            ("<?php ‸mylist($a);", Absent),
            ("<?php ‸enum_list($a);", Absent),
            ("<?php ‸list($a 2) = $x;", Absent),
            ("<?php ‸list($a, list($b 2)) = $x;", Absent),
            ("<?php ‸[$a, $b 2] = $x;", Absent),
            ("<?php $a = ‸list($b, $c;", Absent),
            ("<?php foreach ($xs as ‸[$a, $b)) {}", Absent),
        ],
    );
    check(
        "Convert to traditional list syntax",
        &[
            ("<?php ‸[$a, $b] = $x;", Text("<?php list($a, $b) = $x;")),
            ("<?php $a = ‸[$b] = $x;", Text("<?php $a = list($b) = $x;")),
            ("<?php ‸['a' => $a, 'b' => $b] = $x;", Text("<?php list('a' => $a, 'b' => $b) = $x;")),
            ("<?php ‸[&$a, &$b] = $x;", Text("<?php list(&$a, &$b) = $x;")),
            ("<?php ‸['a' => &$a] = $x;", Text("<?php list('a' => &$a) = $x;")),
            ("<?php ‸[$a, $b,] = $x;", Text("<?php list($a, $b,) = $x;")),
            ("<?php ‸[, $b] = $x;", Text("<?php list(, $b) = $x;")),
            ("<?php ‸list(&$a, &$b, $c 2) = $x;", Absent),
            ("<?php ‸list(&$a, &$b, [$c 2]) = $x;", Absent),
            ("<?php ‸[$a, [$b, $c]] = $x;", Text("<?php list($a, list($b, $c)) = $x;")),
            ("<?php ‸['a' => [$b]] = $x;", Text("<?php list('a' => list($b)) = $x;")),
            ("<?php [$a, ‸[$b, $c]] = $x;", Text("<?php list($a, list($b, $c)) = $x;")),
            (
                "<?php ‸[\n    'a' => $a, // first\n    $b,\n] = $x;",
                Text("<?php list(\n    'a' => $a, // first\n    $b,\n) = $x;"),
            ),
            ("<?php ‸[/* ids */ $a, $b /* end */] = $x;", Text("<?php list(/* ids */ $a, $b /* end */) = $x;")),
            ("<?php foreach ($xs as ‸[$a, $b]) {}", Text("<?php foreach ($xs as list($a, $b)) {}")),
            ("<?php foreach ($xs as $k => ‸[$a, $b]) {}", Text("<?php foreach ($xs as $k => list($a, $b)) {}")),
            ("<?php foreach ($xs as $k => ‸[$a, [$b]]) {}", Text("<?php foreach ($xs as $k => list($a, list($b))) {}")),
            ("<?php $a = list($‸b) = $x;", Absent),
            ("<?php $a = list($b‸) = $x;", Absent),
            ("<?php $a =‸ list($b) = $x;", Absent),
            ("<?php $a = ‸[$b] = $x;", Text("<?php $a = list($b) = $x;")),
            ("<?php $a = [‸$b] = $x;", Text("<?php $a = list($b) = $x;")),
            ("<?php $a = [‸ $b] = $x;", Text("<?php $a = list( $b) = $x;")),
            ("<?php $a = [ $‸b] = $x;", Absent),
            ("<?php $a = [$b‸] = $x;", Absent),
            ("<?php $a =‸ [$b] = $x;", Absent),
            ("<?php $a = ‸[1, 2];", Absent),
            ("<?php $a = [‸1, 2];", Absent),
            ("<?php return ‸[$a];", Absent),
            ("<?php foo(‸[$a]);", Absent),
            ("<?php $a = [‸[$b]];", Absent),
            ("<?php $a = ‸list($b);", Absent),
            ("<?php $a = list(‸$b);", Absent),
            ("<?php ‸list($a);", Absent),
            ("<?php echo ‸list($a);", Absent),
            ("<?php foo(‸list($a));", Absent),
            ("<?php $a = ‸list($b) + $c;", Absent),
            ("<?php ‸list($a) == $x;", Absent),
            ("<?php ‸list($a) .= $x;", Absent),
            ("<?php ‸list($a) += $x;", Absent),
            ("<?php ‸list($a) ??= $x;", Absent),
            ("<?php ‸[$a];", Absent),
            ("<?php echo ‸[$a];", Absent),
            ("<?php foo(‸[$a]);", Absent),
            ("<?php $a = ‸[$b] + $c;", Absent),
            ("<?php ‸[$a] == $x;", Absent),
            ("<?php ‸[$a] .= $x;", Absent),
            ("<?php ‸[$a] += $x;", Absent),
            ("<?php $a = fn() => ‸[$b];", Absent),
            ("<?php function f($a = ‸[$b]) {}", Absent),
            ("<?php class A { public $p = ‸[$a]; }", Absent),
            ("<?php foreach (‸[$a] as $b) {}", Absent),
            ("<?php foreach (‸list($a) as $b) {}", Absent),
            ("<?php foreach ($xs as ‸list($a) => $b) {}", Absent),
            ("<?php $a = [‸list($b)];", Absent),
            ("<?php $a = array(‸list($b));", Absent),
            ("<?php $a = array(‸[$b]);", Absent),
            ("<?php ‸list($a)[0] = $x;", Absent),
            ("<?php ‸[$a][0] = $x;", Absent),
            ("<?php Foo::‸list($a);", Absent),
            ("<?php $a = Foo::‸list($b);", Absent),
            ("<?php $a = Foo::‸list($b) = $c;", Absent),
            ("<?php $o->‸list($a);", Absent),
            ("<?php $o?->‸list($a);", Absent),
            ("<?php \\‸list($a);", Absent),
            ("<?php function ‸list($a) {}", Absent),
            ("<?php new ‸list($a);", Absent),
            ("<?php Foo::\n    ‸list($a);", Absent),
            ("<?php Foo::/* c */‸list($a);", Absent),
            ("<?php Foo:: // c\n  # d\n  ‸list($a);", Absent),
            ("<?php $o-> /* c */ ‸list($a);", Absent),
            ("<?php ‸mylist($a);", Absent),
            ("<?php ‸enum_list($a);", Absent),
            ("<?php ‸list($a 2) = $x;", Absent),
            ("<?php ‸list($a, list($b 2)) = $x;", Absent),
            ("<?php ‸[$a, $b 2] = $x;", Absent),
            ("<?php $a = ‸list($b, $c;", Absent),
            ("<?php foreach ($xs as ‸[$a, $b)) {}", Absent),
        ],
    );
}

#[test]
fn concatenation_becomes_interpolation() {
    check(
        "Convert concatenation to string interpolation",
        &[
            ("<?php ‸'Hello ' . $name;", Text("<?php \"Hello $name\";")),
            ("<?php ‸$a . ' b';", Text("<?php \"$a b\";")),
            ("<?php ‸'a' . $b . 'c';", Text("<?php \"a{$b}c\";")),
            ("<?php ‸'a' . $b . ' c';", Text("<?php \"a$b c\";")),
            ("<?php ‸$a . $b;", Text("<?php \"$a$b\";")),
            ("<?php ‸'a' . 'b';", Text("<?php \"ab\";")),
            ("<?php ‸$a . $b . 'c';", Text("<?php \"$a{$b}c\";")),
            ("<?php ‸'a' . $b . '[0]';", Text("<?php \"a{$b}[0]\";")),
            ("<?php ‸'' . $a;", Text("<?php \"$a\";")),
            ("<?php ‸$a . '';", Text("<?php \"$a\";")),
            ("<?php ‸'' . '';", Text("<?php \"\";")),
            ("<?php ‸$a . '1';", Text("<?php \"{$a}1\";")),
            ("<?php ‸$a . '_x';", Text("<?php \"{$a}_x\";")),
            ("<?php ‸$a . '->b';", Text("<?php \"{$a}->b\";")),
            ("<?php ‸$a . '?->b';", Text("<?php \"{$a}?->b\";")),
            ("<?php ‸$a . '[0]';", Text("<?php \"{$a}[0]\";")),
            ("<?php ‸$a . '-' . '>b';", Text("<?php \"{$a}->b\";")),
            ("<?php ‸$a . '?' . '->b';", Text("<?php \"{$a}?->b\";")),
            ("<?php ‸$a . ' b';", Text("<?php \"$a b\";")),
            ("<?php ‸$a . '-';", Text("<?php \"$a-\";")),
            ("<?php ‸$a . '' . $b;", Text("<?php \"$a$b\";")),
            ("<?php ‸'{' . $a;", Text("<?php \"{{$a}\";")),
            ("<?php ‸'a{' . $b;", Text("<?php \"a{{$b}\";")),
            ("<?php ‸$a . '{' . $b;", Text("<?php \"$a{{$b}\";")),
            ("<?php ‸'it\\'s ' . $name;", Text("<?php \"it's $name\";")),
            ("<?php ‸'say \"hi\" ' . $name;", Text("<?php \"say \\\"hi\\\" $name\";")),
            ("<?php ‸'$5 ' . $name;", Text("<?php \"\\$5 $name\";")),
            ("<?php ‸'a{$b}c' . $x;", Text("<?php \"a{\\$b}c$x\";")),
            ("<?php ‸'C:\\Users\\new' . $name;", Text("<?php \"C:\\Users\\\\new$name\";")),
            ("<?php ‸'dir\\\\' . $name;", Text("<?php \"dir\\\\$name\";")),
            ("<?php ‸'a\\\\b' . $name;", Text("<?php \"a\\b$name\";")),
            ("<?php ‸\"$\" . $a . 'c';", Text("<?php \"\\${$a}c\";")),
            ("<?php ‸\"a\\n\" . $b;", Text("<?php \"a\\n$b\";")),
            ("<?php ‸\"\\x41\" . $b;", Text("<?php \"\\x41$b\";")),
            ("<?php ‸\"\\u{41}\" . $b;", Text("<?php \"\\u{41}$b\";")),
            ("<?php ‸\"\\101\" . $b;", Text("<?php \"\\101$b\";")),
            ("<?php ‸\"say \\\"hi\\\"\" . $b;", Text("<?php \"say \\\"hi\\\"$b\";")),
            ("<?php ‸\"costs \\$5\" . $b;", Text("<?php \"costs \\$5$b\";")),
            ("<?php ‸\"\\\\x41\" . $b;", Text("<?php \"\\\\x41$b\";")),
            ("<?php ‸\"$5\" . $b;", Text("<?php \"\\$5$b\";")),
            ("<?php ‸'a' . $b;", Text("<?php \"a$b\";")),
            ("<?php 'a'‸ . $b;", Text("<?php \"a$b\";")),
            ("<?php 'a' ‸. $b;", Text("<?php \"a$b\";")),
            ("<?php 'a' . ‸$b;", Text("<?php \"a$b\";")),
            ("<?php 'a' . $b‸;", Text("<?php \"a$b\";")),
            ("<?php ‸foo() . 'a';", Absent),
            ("<?php ‸'a' . foo();", Absent),
            ("<?php ‸$o->p . 'a';", Absent),
            ("<?php ‸$a[0] . 'b';", Absent),
            ("<?php ‸Foo::BAR . 'a';", Absent),
            ("<?php ‸'a' . 1;", Absent),
            ("<?php ‸'a' . 1.5;", Absent),
            ("<?php ‸'a' . true;", Absent),
            ("<?php ‸'a' . null;", Absent),
            ("<?php ‸'a' . $a + $b;", Absent),
            ("<?php ‸'a' + $b . 'c';", Absent),
            ("<?php ‸'a' . $b . foo();", Absent),
            ("<?php ‸$a . $$b;", Absent),
            ("<?php ‸$a . ${b};", Absent),
            ("<?php ‸'a' . \"hi $name\";", Absent),
            ("<?php ‸\"hi $name\" . 'b';", Absent),
            ("<?php ‸'a' . (\"b\");", Absent),
            ("<?php ‸('a') . $b;", Absent),
            ("<?php ‸('a' . $b);", Absent),
            ("<?php ‸'a' . ($b . 'c');", Absent),
            ("<?php ‸$a + $b;", Absent),
            ("<?php ‸$a .= 'b';", Absent),
            ("<?php ‸$a .= $b;", Absent),
            ("<?php ‸$a += 'b';", Absent),
            ("<?php ‸$a;", Absent),
            ("<?php ‸'a';", Absent),
            ("<?php ‸'';", Absent),
            ("<?php ‸\"a\";", Absent),
            ("<?php ‸\"$a\";", Absent),
            ("<?php ('a' . ‸$b);", Absent),
            ("<?php (‸'a' . $b);", Absent),
            ("<?php \"{$a . ‸$b}\";", Absent),
            ("<?php ‸'a' /* c */ . $b;", Absent),
            ("<?php ‸'a' . /* c */ $b;", Absent),
            ("<?php ‸'a' . // c\n    $b;", Absent),
            ("<?php ‸'a' .\n    $b;", Absent),
            ("<?php ‸'a' . $b\n    . $c;", Absent),
            ("<?php ‸'a' . <<<EOT\nhi\nEOT;", Absent),
            ("<?php ‸'a' . <<<'EOT'\nhi\nEOT;", Absent),
        ],
    );
}

#[test]
fn interpolation_becomes_concatenation() {
    check(
        "Convert string interpolation to concatenation",
        &[
            ("<?php ‸\"Hello $name\";", Text("<?php 'Hello ' . $name;")),
            ("<?php ‸\"$a b\";", Text("<?php $a . ' b';")),
            ("<?php ‸\"a{$b}c\";", Text("<?php 'a' . $b . 'c';")),
            ("<?php ‸\"a${b}c\";", Text("<?php 'a' . $b . 'c';")),
            ("<?php ‸\"$a$b\";", Text("<?php $a . $b;")),
            ("<?php ‸\"$a$b$c\";", Text("<?php $a . $b . $c;")),
            ("<?php ‸\"$a{$b}\";", Text("<?php $a . $b;")),
            ("<?php ‸\"${a}${b}\";", Text("<?php $a . $b;")),
            ("<?php ‸\"a$b\";", Text("<?php 'a' . $b;")),
            ("<?php ‸\"$a b$c\";", Text("<?php $a . ' b' . $c;")),
            ("<?php ‸\"a$b c$d\";", Text("<?php 'a' . $b . ' c' . $d;")),
            ("<?php ‸\"$a-$b\";", Text("<?php $a . '-' . $b;")),
            ("<?php ‸\"$a \";", Text("<?php $a . ' ';")),
            ("<?php ‸\" $a\";", Text("<?php ' ' . $a;")),
            ("<?php ‸\"{ $a}\";", Text("<?php '{ ' . $a . '}';")),
            ("<?php ‸\"{{$a}}\";", Text("<?php '{' . $a . '}';")),
            ("<?php ‸\"{{$a}\";", Text("<?php '{' . $a;")),
            ("<?php ‸\"$a}\";", Text("<?php $a . '}';")),
            ("<?php ‸b\"Hello $name\";", Text("<?php 'Hello ' . $name;")),
            ("<?php ‸\"it's $name\";", Text("<?php 'it\\'s ' . $name;")),
            ("<?php ‸\"say \\\"hi\\\" $name\";", Text("<?php 'say \"hi\" ' . $name;")),
            ("<?php ‸\"a\\\"b$c\";", Text("<?php 'a\"b' . $c;")),
            ("<?php ‸\"costs \\$5 for $name\";", Text("<?php 'costs $5 for ' . $name;")),
            ("<?php ‸\"a\\$b$c\";", Text("<?php 'a$b' . $c;")),
            ("<?php ‸\"a\\\\b $name\";", Text("<?php 'a\\b ' . $name;")),
            ("<?php ‸\"a\\\\nb$c\";", Text("<?php 'a\\nb' . $c;")),
            ("<?php ‸\"C:\\\\Users\\\\$name\";", Text("<?php 'C:\\Users\\\\' . $name;")),
            ("<?php ‸\"a\\q$b\";", Text("<?php 'a\\q' . $b;")),
            ("<?php ‸\"a\\xZ$b\";", Text("<?php 'a\\xZ' . $b;")),
            ("<?php ‸\"Hello \";", Absent),
            ("<?php ‸\"\";", Absent),
            ("<?php ‸\"$a\";", Absent),
            ("<?php ‸\"{$a}\";", Absent),
            ("<?php ‸\"${a}\";", Absent),
            ("<?php ‸'Hello $name';", Absent),
            ("<?php ‸\"$\";", Absent),
            ("<?php ‸\"$5\";", Absent),
            ("<?php ‸\"$a->b\";", Absent),
            ("<?php ‸\"$a?->b $c\";", Absent),
            ("<?php ‸\"$a[0] $b\";", Absent),
            ("<?php ‸\"{$a->b} $c\";", Absent),
            ("<?php ‸\"{$a[0]} $c\";", Absent),
            ("<?php ‸\"{$a + 1} $c\";", Absent),
            ("<?php ‸\"{$a } $c\";", Absent),
            ("<?php ‸\"${$a} $c\";", Absent),
            ("<?php ‸\"${a[0]} $c\";", Absent),
            ("<?php ‸\"${a . b} $c\";", Absent),
            ("<?php ‸\"${a->b} $c\";", Absent),
            ("<?php ‸\"a\\n$b\";", Absent),
            ("<?php ‸\"a\\r$b\";", Absent),
            ("<?php ‸\"a\\t$b\";", Absent),
            ("<?php ‸\"a\\v$b\";", Absent),
            ("<?php ‸\"a\\e$b\";", Absent),
            ("<?php ‸\"a\\f$b\";", Absent),
            ("<?php ‸\"a\\0$b\";", Absent),
            ("<?php ‸\"a\\101$b\";", Absent),
            ("<?php ‸\"a\\x41$b\";", Absent),
            ("<?php ‸\"a\\u{41}$b\";", Absent),
            ("<?php ‸\"a\\{b$c\";", Absent),
            ("<?php ‸\"a\\{$b\";", Absent),
            ("<?php ‸<<<EOT\nHello $name\nEOT;", Absent),
            ("<?php ‸<<<'EOT'\nHello $name\nEOT;", Absent),
            ("<?php $x = ‸\"Hello $name\";", Text("<?php $x = 'Hello ' . $name;")),
            ("<?php return ‸\"Hello $name\";", Text("<?php return 'Hello ' . $name;")),
            ("<?php echo ‸\"Hello $name\";", Text("<?php echo 'Hello ' . $name;")),
            ("<?php foo(‸\"Hello $name\");", Text("<?php foo('Hello ' . $name);")),
            ("<?php foo(msg: ‸\"Hello $name\");", Text("<?php foo(msg: 'Hello ' . $name);")),
            ("<?php [‸\"Hello $name\"];", Text("<?php ['Hello ' . $name];")),
            ("<?php array(‸\"Hello $name\");", Text("<?php array('Hello ' . $name);")),
            ("<?php $x = \"Hel‸lo $name\";", Text("<?php $x = 'Hello ' . $name;")),
            ("<?php ‸\"Hello $name\" . $x;", Text("<?php 'Hello ' . $name . $x;")),
            ("<?php $x . ‸\"Hello $name\";", Text("<?php $x . 'Hello ' . $name;")),
            ("<?php $x == ‸\"Hello $name\";", Text("<?php $x == 'Hello ' . $name;")),
            ("<?php ‸\"Hello $name\" == $x;", Text("<?php 'Hello ' . $name == $x;")),
            ("<?php $x ?? ‸\"Hello $name\";", Text("<?php $x ?? 'Hello ' . $name;")),
            ("<?php $x ? ‸\"Hello $name\" : $y;", Text("<?php $x ? 'Hello ' . $name : $y;")),
            ("<?php (‸\"Hello $name\")[0];", Text("<?php ('Hello ' . $name)[0];")),
            ("<?php $x .= ‸\"Hello $name\";", Text("<?php $x .= 'Hello ' . $name;")),
            (
                "<?php match ($x) { 1 => ‸\"Hello $name\", default => \"Bye $name\" };",
                Text("<?php match ($x) { 1 => 'Hello ' . $name, default => \"Bye $name\" };"),
            ),
            ("<?php ‸\"Hello $name\"[0];", Absent),
            ("<?php ‸\"Hello $name\"->prop;", Absent),
            ("<?php (int) ‸\"Hello $name\";", Absent),
            ("<?php !‸\"Hello $name\";", Absent),
            ("<?php @‸\"Hello $name\";", Absent),
            ("<?php -‸\"Hello $name\";", Absent),
            ("<?php ‸\"Hello $name\" + 1;", Absent),
            ("<?php ‸\"Hello $name\" << 1;", Absent),
            ("<?php ‸\"Hello $name\" instanceof Foo;", Absent),
            ("<?php clone ‸\"Hello $name\";", Absent),
            ("<?php ‸\"Hello $name\"();", Absent),
            ("<?php [...‸\"Hello $name\"];", Absent),
            ("<?php foo(...‸\"Hello $name\");", Absent),
            ("<?php \"{$a[\"Hello $na‸me\"]}\";", Absent),
        ],
    );
}

fn property(body: &str, level: Option<&str>) -> (String, Vec<Intention>) {
    at_caret(&format!("<?php\nclass A\n{{\n{body}\n}}\n"), level)
}

#[test]
fn a_property_gets_accessors_visibilities_and_the_type_of_its_value() {
    let all = ["Add getter", "Add setter", "Add getter and setter", "Add fluent setter"];
    let with = |first: &[&str], last: &[&str]| -> Vec<String> {
        first.iter().chain(&all).chain(last).map(|s| s.to_string()).collect()
    };
    let own = |s: &[&str]| -> Vec<String> { s.iter().map(|s| s.to_string()).collect() };
    let other = ["Make 'protected'", "Make 'public'"];
    for (body, level, expected) in [
        (
            "    protected $na‸me = '';",
            None,
            with(&["Add 'string' as the property's type"], &["Make 'private'", "Make 'public'"]),
        ),
        (
            "    private ?int $id‸;\n\n    public function getId(): ?int\n    {\n        return $this->id;\n    }",
            None,
            own(&["Add setter", "Add fluent setter", "Make 'protected'", "Make 'public'"]),
        ),
        ("    public readonly int $i‸d;", None, own(&["Add getter", "Make 'private'", "Make 'protected'"])),
        ("    public function __construct(private int $i‸d) {}", None, with(&[], &other)),
        ("    private int $id;\n\n    public function f() { return $this->i‸d; }", None, own(&[])),
        ("    private static int $co‸unt = 0;", None, own(&[])),
        ("    private $a‸ = null;", None, with(&[], &other)),
        ("    private $a‸ = 1 + 2;", None, with(&[], &other)),
        ("    private $a‸ = [];", Some("7.3"), with(&[], &other)),
        (
            "    public string $a‸;",
            Some("8.4"),
            with(&[], &["Make 'private(set)'", "Make 'private'", "Make 'protected'"]),
        ),
        ("    public private(set) string $a‸;", Some("8.4"), with(&[], &[])),
    ] {
        let titles = property(body, level).1.into_iter().map(|i| i.title.into_owned());
        // Promoting it and documenting the constructor are rewrites of their own.
        let own = |t: &String| (t.starts_with("Add ") || t.starts_with("Make ")) && t != "Add PHPDoc";
        let found: Vec<String> = titles.filter(own).collect();
        assert_eq!(found, expected, "{body}");
    }
}

#[test]
fn a_property_action_changes_the_class() {
    for (body, level, title, expected) in [
        (
            "    private bool $active‸;",
            None,
            "Add getter",
            "    private bool $active;\n\n    public function isActive(): bool\n    {\n        return $this->active;\n    }",
        ),
        (
            "    private string $na‸me;",
            None,
            "Add fluent setter",
            "    private string $name;\n\n    public function setName(string $name): self\n    {\n        $this->name = $name;\n\n        return $this;\n    }",
        ),
        (
            "    private $a, $b‸;",
            None,
            "Add getter and setter",
            "    private $a, $b;\n\n    public function getB()\n    {\n        return $this->b;\n    }\n\n    public function setB($b): void\n    {\n        $this->b = $b;\n    }",
        ),
        ("    var $a‸;", None, "Make 'private'", "    private $a;"),
        ("    #[Id]\n    readonly int $a‸;", None, "Make 'protected'", "    #[Id]\n    protected readonly int $a;"),
        (
            "    public function __construct(private int $i‸d) {}",
            None,
            "Make 'public'",
            "    public function __construct(public int $id) {}",
        ),
        ("    public $items‸ = [];", None, "Add 'array' as the property's type", "    public array $items = [];"),
        ("    public string $a‸;", Some("8.4"), "Make 'private(set)'", "    public private(set) string $a;"),
    ] {
        let (mut text, found) = property(body, level);
        let action = found.into_iter().find(|i| i.title == title).unwrap_or_else(|| panic!("{title} on {body}"));
        action.edits.iter().rev().for_each(|(range, insert)| text.replace_range(range.clone(), insert));
        assert_eq!(text, format!("<?php\nclass A\n{{\n{expected}\n}}\n"), "{title} on {body}");
    }
    let short =
        |level| at_caret("<?php ‸list($a) = $x;", Some(level)).1.iter().any(|i| i.title.contains("list syntax"));
    assert!(short("7.1") && !short("7.0"));
}

#[test]
fn else_ifs_are_merged_and_split() {
    check(
        "Merge 'else-if'",
        &[
            (
                "<?php if ($a) {\n    a();\n} el‸se {\n    if ($b) {\n        b();\n    } else {\n        c();\n    }\n}",
                Text("<?php if ($a) {\n    a();\n} elseif ($b) {\n    b();\n} else {\n    c();\n}"),
            ),
            (
                "<?php if ($a) {\n} el‸se {\n    if ($b) {\n        $s = 'x\n    y';\n    }\n}",
                Text("<?php if ($a) {\n} elseif ($b) {\n    $s = 'x\n    y';\n}"),
            ),
            ("<?php if ($a) {} el‸se { if ($b) {} c(); }", Absent),
            ("<?php if ($a) {} el‸se { // why\n if ($b) {} }", Absent),
            ("<?php if ($a) {} el‸se /* why */ { if ($b) {} }", Absent),
            ("<?php if ($a) {} el‸se { b(); }", Absent),
            ("<?php if ($a) {} else { i‸f ($b) {} }", Absent),
            ("<?php if ($a) {} el‸se { if ($b): b(); endif; }", Absent),
        ],
    );
    check(
        "Split 'else-if'",
        &[
            (
                "<?php if ($a) {\n    a();\n} else‸if ($b) {\n    b();\n} else {\n    c();\n}",
                Text(
                    "<?php if ($a) {\n    a();\n} else {\n    if ($b) {\n        b();\n    } else {\n        c();\n    }\n}",
                ),
            ),
            (
                "<?php if ($a) {\n} el‸se if ($b) {\n    b();\n}",
                Text("<?php if ($a) {\n} else {\n    if ($b) {\n        b();\n    }\n}"),
            ),
            (
                "<?php if ($a) {\n} else i‸f ($b) {\n    b();\n}",
                Text("<?php if ($a) {\n} else {\n    if ($b) {\n        b();\n    }\n}"),
            ),
            (
                "<?php if ($a) {\n} else‸if ($b) {\n    b();\n} elseif ($c) {\n    c();\n}",
                Text(
                    "<?php if ($a) {\n} else {\n    if ($b) {\n        b();\n    } elseif ($c) {\n        c();\n    }\n}",
                ),
            ),
            (
                "<?php if ($a) {\n} else‸if ($b) {\n    $s = 'x\ny';\n}",
                Text("<?php if ($a) {\n} else {\n    if ($b) {\n        $s = 'x\ny';\n    }\n}"),
            ),
            ("<?php if ($a): a(); else‸if ($b): b(); endif;", Absent),
            ("<?php if ($a) {} el‸se /* why */ if ($b) {}", Absent),
            ("<?php if ($a) {} el‸se { b(); }", Absent),
        ],
    );
}

#[test]
fn ifs_are_split_and_joined_at_and() {
    check(
        "Split into 2 'if' statements",
        &[
            (
                "<?php if ($a && $b &‸& $c) {\n    x();\n}",
                Text("<?php if ($a && $b) {\n    if ($c) {\n        x();\n    }\n}"),
            ),
            ("<?php if ($a &‸& $b && $c) x();", Text("<?php if ($a) {\n    if ($b && $c) x();\n}")),
            ("<?php if ($a &‸& $b) {} else {}", Absent),
            ("<?php if ($a &‸& $b) {} elseif ($c) {}", Absent),
            ("<?php if ($a || $b &‸& $c) {}", Absent),
            ("<?php if (($a &‸& $b) || $c) {}", Absent),
            ("<?php if ($a /* c */ &‸& $b) {}", Absent),
            ("<?php if ($a &‸& $b) /* c */ {}", Absent),
            ("<?php if ($a &‸& $b): x(); endif;", Absent),
        ],
    );
    check(
        "Join two 'if' statements",
        &[
            ("<?php i‸f ($a) {\n    if ($b) {\n        x();\n    }\n}", Text("<?php if ($a && $b) {\n    x();\n}")),
            ("<?php if ($a) {\n    i‸f ($b) {\n        x();\n    }\n}", Text("<?php if ($a && $b) {\n    x();\n}")),
            ("<?php i‸f ($a || $b) {\n    if ($c = f()) x();\n}", Text("<?php if (($a || $b) && ($c = f())) x();")),
            (
                "<?php i‸f ($a == 1) {\n    if ($b) {\n        x();\n    }\n}",
                Text("<?php if ($a == 1 && $b) {\n    x();\n}"),
            ),
            ("<?php i‸f ($a) { if ($b) {} } else {}", Absent),
            ("<?php i‸f ($a) { if ($b) {} else {} }", Absent),
            ("<?php i‸f ($a) { if ($b) {} c(); }", Absent),
            ("<?php i‸f ($a) { // why\n if ($b) {} }", Absent),
            ("<?php if ($a) { if ($b) { x‸(); } }", Absent),
        ],
    );
}

#[test]
fn comparisons_are_flipped() {
    check("Flip '==='", &[("<?php null ‸=== $x;", Text("<?php $x === null;"))]);
    check("Flip '<' to '>'", &[("<?php $a ‸< $b;", Text("<?php $b > $a;"))]);
    check("Flip '>=' to '<='", &[("<?php $a >‸= f();", Text("<?php f() <= $a;"))]);
    check("Flip '=='", &[("<?php $x ‸== $y = 5;", Text("<?php ($y = 5) == $x;")), ("<?php f() ‸== g();", Absent)]);
    check("Flip '!='", &[("<?php if (count($a) !‸= 0) {}", Text("<?php if (0 != count($a)) {}"))]);
    check(
        "Flip",
        &[("<?php $a ‸<=> $b;", Absent), ("<?php $a ‸+ $b;", Absent), ("<?php $a == function () { x‸(); };", Absent)],
    );
}

#[test]
fn braces_are_added_and_removed() {
    check(
        "Add braces to",
        &[
            ("<?php i‸f ($a) foo();", Text("<?php if ($a) {\n    foo();\n}")),
            ("<?php if ($a)\n    foo();\nel‸se\n    bar();", Text("<?php if ($a)\n    foo();\nelse {\n    bar();\n}")),
            ("<?php i‸f ($a) foo(); else bar();", Text("<?php if ($a) {\n    foo();\n} else bar();")),
            ("<?php if ($a) {} else‸if ($b) foo();", Text("<?php if ($a) {} elseif ($b) {\n    foo();\n}")),
            ("<?php fore‸ach ($xs as $x) echo $x;", Text("<?php foreach ($xs as $x) {\n    echo $x;\n}")),
            ("<?php f‸or ($i = 0; $i < 3; $i++) f($i);", Text("<?php for ($i = 0; $i < 3; $i++) {\n    f($i);\n}")),
            ("<?php wh‸ile ($a) $a--;", Text("<?php while ($a) {\n    $a--;\n}")),
            ("<?php d‸o $a--; while ($a);", Text("<?php do {\n    $a--;\n} while ($a);")),
            (
                "<?php function f() {\n    i‸f ($a)\n        foreach ($b as $c)\n            g($c);\n}",
                Text("<?php function f() {\n    if ($a) {\n        foreach ($b as $c)\n            g($c);\n    }\n}"),
            ),
            ("<?php i‸f ($a) { f(); }", Absent),
            ("<?php i‸f ($a): f(); endif;", Absent),
            ("<?php wh‸ile ($a);", Absent),
            ("<?php i‸f ($a) /* x */ f();", Absent),
            ("<?php if ($a) f(); el‸se if ($b) g();", Absent),
            ("<?php if ($a) f‸oo();", Absent),
        ],
    );
    check(
        "Add braces to 'foreach' statement",
        &[("<?php fore‸ach ($xs as $x) f();", Text("<?php foreach ($xs as $x) {\n    f();\n}"))],
    );
    check(
        "Remove braces from",
        &[
            ("<?php i‸f ($a) {\n    foo();\n}", Text("<?php if ($a)\n    foo();")),
            (
                "<?php if ($a) {\n    foo();\n} el‸se {\n    bar();\n}",
                Text("<?php if ($a) {\n    foo();\n} else\n    bar();"),
            ),
            (
                "<?php i‸f ($a) {\n    foo();\n} else {\n    bar();\n}",
                Text("<?php if ($a)\n    foo();\nelse {\n    bar();\n}"),
            ),
            (
                "<?php if ($a) {\n} else‸if ($b) {\n    foo();\n} else {\n    bar();\n}",
                Text("<?php if ($a) {\n} elseif ($b)\n    foo();\nelse {\n    bar();\n}"),
            ),
            ("<?php fore‸ach ($xs as $x) { echo $x; }", Text("<?php foreach ($xs as $x)\n    echo $x;")),
            ("<?php d‸o {\n    $a--;\n} while ($a);", Text("<?php do\n    $a--;\nwhile ($a);")),
            ("<?php wh‸ile ($a) {\n    if ($b) f();\n}", Text("<?php while ($a)\n    if ($b) f();")),
            (
                "<?php i‸f ($a) { foreach ($b as $c) { if ($c) f(); } } else g();",
                Text("<?php if ($a)\n    foreach ($b as $c) { if ($c) f(); }\nelse g();"),
            ),
            ("<?php i‸f ($a) { f(); g(); }", Absent),
            ("<?php i‸f ($a) {}", Absent),
            ("<?php i‸f ($a) { // why\n f(); }", Absent),
            ("<?php i‸f ($a) { function g() {} }", Absent),
            ("<?php i‸f ($a) { if ($b) f(); } else g();", Absent),
            ("<?php i‸f ($a) { foreach ($b as $c) if ($c) f(); } else g();", Absent),
            ("<?php if ($x) wh‸ile ($a) { if ($b) f(); } else g();", Absent),
            ("<?php if ($x) {} elseif ($y) wh‸ile ($a) { if ($b) f(); } else g();", Absent),
        ],
    );
}

#[test]
fn declarations_and_assignments_are_split() {
    check(
        "Split into separate declarations",
        &[
            (
                "<?php class A {\n    private ?int $a‸ = null, $b = 1;\n}",
                Text("<?php class A {\n    private ?int $a = null;\n    private ?int $b = 1;\n}"),
            ),
            (
                "<?php class A {\n    const X = 1, ‸Y = 2;\n}",
                Text("<?php class A {\n    const X = 1;\n    const Y = 2;\n}"),
            ),
            ("<?php \nconst ‸X = 1, Y = 2;", Text("<?php \nconst X = 1;\nconst Y = 2;")),
            (
                "<?php function f() {\n    static $a‸, $b = 0;\n}",
                Text("<?php function f() {\n    static $a;\n    static $b = 0;\n}"),
            ),
            (
                "<?php function f() {\n    glo‸bal $a, $b;\n}",
                Text("<?php function f() {\n    global $a;\n    global $b;\n}"),
            ),
            ("<?php class A { public $a‸; }", Absent),
            ("<?php class A { public $a‸, /* b */ $b; }", Absent),
            ("<?php class A { public $a = fn() => $‸x, $b; }", Absent),
            ("<?php if ($c) glo‸bal $a, $b;", Absent),
        ],
    );
    check(
        "Split into separate assignments",
        &[
            ("<?php \n$a = $‸b = 0;", Text("<?php \n$b = 0;\n$a = $b;")),
            (
                "<?php function f() {\n    $this->x = $a = $b ‸= g();\n}",
                Text("<?php function f() {\n    $b = g();\n    $a = $b;\n    $this->x = $a;\n}"),
            ),
            ("<?php $a = $o->‸b = 0;", Absent),
            ("<?php $a‸ = 0;", Absent),
            ("<?php $a = $b += ‸1;", Absent),
            ("<?php if ($c) $a = $‸b = 0;", Absent),
            ("<?php $a = &$‸b;", Absent),
            ("<?php $a[f()] = $b ‸= g();", Absent),
        ],
    );
    check(
        "Add 'declare(strict_types=1)'",
        &[
            ("<?p‸hp\n\nnamespace App;\n", Text("<?php\n\ndeclare(strict_types=1);\n\nnamespace App;\n")),
            ("<?php‸ echo 1;", Text("<?php\n\ndeclare(strict_types=1);\n echo 1;")),
            ("<?php ‸echo 1;", Absent),
            ("<?php‸\ndeclare(strict_types=1);\n", Absent),
            ("<?php‸ declare(STRICT_TYPES = 0);", Absent),
            ("<html>‸<?php echo 1;", Absent),
            ("<?php echo‸ 1;", Absent),
        ],
    );
}

#[test]
fn doc_comments_are_made_from_signatures() {
    check(
        "Add PHPDoc",
        &[
            (
                "<?php\nclass A {\n    #[Pure]\n    public function ‸sum(int $a, ?string &$b, int ...$rest): int { return 1; }\n}",
                Text(
                    "<?php\nclass A {\n    /**\n     * \n     * @param int $a\n     * @param ?string $b\n     * @param int ...$rest\n     * @return int\n     */\n    #[Pure]\n    public function sum(int $a, ?string &$b, int ...$rest): int { return 1; }\n}",
                ),
            ),
            ("<?php\nfunction ‸f($x): void {}", Text("<?php\n/**\n * \n * @param $x\n */\nfunction f($x): void {}")),
            (
                "<?php\nclass A {\n    function __construct‸(private readonly int|string $x = 1) {}\n}",
                Text(
                    "<?php\nclass A {\n    /**\n     * \n     * @param int|string $x\n     */\n    function __construct(private readonly int|string $x = 1) {}\n}",
                ),
            ),
            (
                "<?php\nabstract class A {\n    abstract protected function f‸();\n}",
                Text("<?php\nabstract class A {\n    /**\n     * \n     */\n    abstract protected function f();\n}"),
            ),
            ("<?php\nfunction f() { ‸return 1; }", Absent),
            ("<?php\n/** Doc. */\nfunction ‸f() {}", Absent),
            ("<?php\n$a = 1; function ‸f() {}", Absent),
        ],
    );
    check(
        "Update PHPDoc",
        &[
            (
                "<?php\n/**\n * Sums.\n *\n * @param int $b The second,\n *               on two lines.\n * @param int $gone\n * @throws E\n */\nfunction ‸f(int $a, int $b, string $c) {}",
                Text(
                    "<?php\n/**\n * Sums.\n *\n * @param int $a\n * @param int $b The second,\n *               on two lines.\n * @param string $c\n * @throws E\n */\nfunction f(int $a, int $b, string $c) {}",
                ),
            ),
            (
                "<?php\n    /**\n     * @param int $a\n‸     */\n    function f(int $a): ?int {}",
                Text(
                    "<?php\n    /**\n     * @param int $a\n     * @return ?int\n     */\n    function f(int $a): ?int {}",
                ),
            ),
            (
                "<?php\n/**\n * Summary.\n */\nfunction ‸f(): string {}",
                Text("<?php\n/**\n * Summary.\n * @return string\n */\nfunction f(): string {}"),
            ),
            (
                "<?php\n/**\n * @deprecated\n * @return int\n */\nfunction ‸f($a): int {}",
                Text("<?php\n/**\n * @deprecated\n * @param $a\n * @return int\n */\nfunction f($a): int {}"),
            ),
            ("<?php\n/**\n * @param array &$a\n * @param mixed ...$b\n */\nfunction ‸f(array &$a, ...$b) {}", Absent),
            ("<?php\n/**\n * @param int $a\n * @return int\n */\nfunction ‸f(int $a): int {}", Absent),
            ("<?php\n/** Doc. */\nfunction ‸f(int $a) {}", Absent),
            ("<?php\n/**\n */\nfunction f(int $a) { ‸}", Absent),
        ],
    );
}

/// What the lines around a change end with stays the same.
#[test]
fn line_breaks_stay_those_of_the_file() {
    for (title, before, after) in [
        (
            "Split 'else-if'",
            "if ($a) {\n} else‸if ($b) {\n    b();\n}",
            "if ($a) {\n} else {\n    if ($b) {\n        b();\n    }\n}",
        ),
        ("Split into 2", "if ($a &‸& $b) {\n    x();\n}", "if ($a) {\n    if ($b) {\n        x();\n    }\n}"),
        ("Join two", "i‸f ($a) {\n    if ($b) {\n        x();\n    }\n}", "if ($a && $b) {\n    x();\n}"),
        ("Add braces", "i‸f ($a)\n    x();\n", "if ($a) {\n    x();\n}\n"),
        ("Remove braces", "i‸f ($a) {\n    x();\n}\n", "if ($a)\n    x();\n"),
        ("Split into separate assignments", "$a = $‸b = 0;\n", "$b = 0;\n$a = $b;\n"),
        ("Add PHPDoc", "function ‸f(int $a) {}\n", "/**\n * \n * @param int $a\n */\nfunction f(int $a) {}\n"),
        (
            "Update PHPDoc",
            "/**\n * A.\n */\nfunction ‸f(int $a) {}\n",
            "/**\n * A.\n * @param int $a\n */\nfunction f(int $a) {}\n",
        ),
    ] {
        let crlf = |t: &str| format!("<?php\n{t}").replace('\n', "\r\n");
        let (text, found) = at_caret(&crlf(before), None);
        let mut out = text;
        let intention = found.iter().find(|i| i.title.starts_with(title)).expect(title);
        for (range, insert) in intention.edits.iter().rev() {
            out.replace_range(range.clone(), insert);
        }
        assert_eq!(out, crlf(after), "{title}");
        assert!(out.is_char_boundary(intention.select.start));
    }
}

#[test]
fn a_new_doc_comment_has_the_caret_on_its_summary() {
    let (_, found) = at_caret("<?php\nfunction ‸f(int $a) {}", None);
    let add = found.iter().find(|i| i.title == "Add PHPDoc").unwrap();
    assert_eq!(add.select.start, "<?php\n/**\n * ".len());
    let syntax = Syntax::new();
    assert_eq!(
        syntax.php_doc_tags("  #[A]\n public function f(int $a, B&C ...$b): ?int;\n}"),
        ["@param int $a", "@param B&C ...$b", "@return ?int"]
    );
    assert_eq!(syntax.php_doc_tags("function f($a) {\n"), ["@param $a"]);
    assert!(syntax.php_doc_tags("$a = function ($b) {};").is_empty());
}

/// PHP rejects a target that mixes `list()` and `[]`.
#[test]
fn a_nested_pattern_converts_with_the_whole_target() {
    check(
        "Convert to short list syntax",
        &[
            ("<?php list(list($a), list($b, ‸list($c))) = $x;", Text("<?php [[$a], [$b, [$c]]] = $x;")),
            ("<?php foreach ($xs as $k => list($a, ‸list($b))) {}", Text("<?php foreach ($xs as $k => [$a, [$b]]) {}")),
            // Another assignment in the chain has its own target.
            ("<?php list($z) = list($a, ‸list($b)) = $x;", Text("<?php list($z) = [$a, [$b]] = $x;")),
            ("<?php list($a 2, ‸list($b)) = $x;", Absent),
        ],
    );
    check(
        "Convert to traditional list syntax",
        &[
            (
                "<?php ['a' => ‸['b' => $b], 'c' => [$c]] = $x;",
                Text("<?php list('a' => list('b' => $b), 'c' => list($c)) = $x;"),
            ),
            ("<?php foreach ($xs as [$a, ‸[$b]]) {}", Text("<?php foreach ($xs as list($a, list($b))) {}")),
            ("<?php [$a, ‸[$b]] = [$x, [$y]];", Text("<?php list($a, list($b)) = [$x, [$y]];")),
            ("<?php [$a 2, ‸[$b]] = $x;", Absent),
        ],
    );
}
