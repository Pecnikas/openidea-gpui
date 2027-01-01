use super::*;

fn lang() -> LanguageId {
    LanguageId::new("kotlin")
}

const ORDERS: &str = r#"package shop.web

import shop.model.Order
import shop.model.NewItem
import org.springframework.web.bind.annotation.*

@RestController
@RequestMapping("/api/orders")
class OrderController(private val orders: OrderService) {
    @PostMapping("/{id}/items")
    suspend fun addItem(
        @PathVariable id: Long,
        @RequestParam(required = false) dryRun: Boolean?,
        @RequestHeader("X-Trace") trace: String,
        @RequestBody item: NewItem,
        request: HttpServletRequest,
    ): ResponseEntity<Order> = orders.add(id, item)

    @GetMapping
    fun all(): List<Order> = orders.all()

    @DeleteMapping(path = ["/{id:\\d+}"])
    fun remove(@PathVariable("id") orderId: Long) { orders.remove(orderId) }

    @RequestMapping(method = [RequestMethod.PUT], value = ["/{id}"])
    fun replace(@PathVariable id: Long, @RequestBody order: Order): Unit {}
}
"#;

const MODEL: &str = r#"package shop.model

import java.time.LocalDate

enum class Status { OPEN, PAID }

data class NewItem(val sku: String, val qty: Int = 1, @JsonProperty("unit-price") val price: Double?, @JsonIgnore val secret: String)

data class Order(val id: Long, val status: Status, val items: List<NewItem>, val due: LocalDate?, val tags: Map<String, String> = emptyMap())
"#;

fn handler(src: &str, at: &str) -> Result<KotlinHandler, String> {
    Syntax::new().kotlin_handler_at(&lang(), src, src.find(at).unwrap())
}

fn client_with(controller: &str, at: &str, files: &[&str]) -> TsClient {
    let s = Syntax::new();
    let h = handler(controller, at).unwrap();
    let unit = s.kotlin_unit(&lang(), controller).unwrap();
    let all: Vec<KotlinUnit> = files.iter().map(|f| s.kotlin_unit(&lang(), f).unwrap()).collect();
    kotlin_ts_client(&h, &unit, &mut |name| {
        all.iter().filter(|u| u.decls.iter().any(|d| d.name == name)).cloned().collect()
    })
}

#[test]
fn composes_the_class_and_the_method_path_and_reads_the_parameters() {
    let h = handler(ORDERS, "fun addItem").unwrap();
    assert_eq!((h.method.as_str(), h.path.as_str()), ("POST", "/api/orders/{id}/items"));
    let kinds: Vec<_> = h.params.iter().map(|p| (p.name.as_str(), p.kind.clone())).collect();
    assert_eq!(
        kinds,
        [
            ("id", ParamKind::Path("id".into())),
            ("dryRun", ParamKind::Query { name: "dryRun".into(), optional: true }),
            ("trace", ParamKind::Header { name: "X-Trace".into(), optional: false }),
            ("item", ParamKind::Body { optional: false }),
        ]
    );
    assert_eq!(h.returns.as_ref().map(|t| t.name.as_str()), Some("Order"));
    assert_eq!(h.notes, ["parameter request (HttpServletRequest) comes from the framework and is not in the client"]);
    assert!(h.problems.is_empty(), "{:?}", h.problems);

    let all = handler(ORDERS, "fun all").unwrap();
    assert_eq!((all.method.as_str(), all.path.as_str()), ("GET", "/api/orders"));
    let remove = handler(ORDERS, "fun remove").unwrap();
    assert_eq!((remove.method.as_str(), remove.path.as_str()), ("DELETE", "/api/orders/{id:\\d+}"));
    assert_eq!(remove.returns, None);
    assert!(remove.problems.is_empty(), "{:?}", remove.problems);
    let replace = handler(ORDERS, "fun replace").unwrap();
    assert_eq!((replace.method.as_str(), replace.path.as_str()), ("PUT", "/api/orders/{id}"));
    assert_eq!(replace.returns, None);
}

#[test]
fn refuses_what_is_no_single_plain_handler() {
    let wrap = |body: &str| format!("@RestController\nclass C {{\n{body}\n}}\n");
    let cases = [
        ("@GetMapping([\"/a\", \"/b\"]) fun f() {}", "several paths"),
        ("@GetMapping(PATH) fun f() {}", "not a plain string literal"),
        ("@GetMapping(\"/a/$x\") fun f() {}", "not a plain string literal"),
        ("@RequestMapping(\"/a\") fun f() {}", "names no request method"),
        ("@RequestMapping(method = [RequestMethod.GET, RequestMethod.POST]) fun f() {}", "several request methods"),
        ("@GetMapping @PostMapping fun f() {}", "several request mappings"),
        ("fun f() {}", "not a request handler"),
        ("@GetMapping(\"/files/**\") fun f() {}", "wildcard"),
    ];
    for (body, why) in cases {
        let err = handler(&wrap(body), "fun f").unwrap_err();
        assert!(err.contains(why), "{body}: {err}");
    }
    let plain = "class C {\n @GetMapping fun f() {}\n}\n";
    assert!(handler(plain, "fun f").unwrap_err().contains("@RestController"));
    assert!(handler("val a = 1\n", "val").unwrap_err().contains("not in a function"));
}

#[test]
fn flags_a_path_variable_without_a_parameter_and_the_reverse() {
    let src = "@RestController\nclass C {\n @GetMapping(\"/a/{x}\") fun f(@PathVariable y: Int) {}\n}\n";
    let h = handler(src, "fun f").unwrap();
    assert_eq!(h.problems.len(), 2, "{:?}", h.problems);
    assert!(h.problems[0].contains("{x}") && h.problems[1].contains("parameter y"));
}

#[test]
fn flags_reactive_and_inferred_return_types() {
    for (ret, why) in [
        (": Flow<Int>", "reactive"),
        (": Mono<Int>", "reactive"),
        (": ResponseEntity<*>", "not known"),
        (" = 1", "inferred"),
    ] {
        let src = format!("@RestController\nclass C {{\n @GetMapping fun f(){ret}\n}}\n");
        let h = handler(&src, "fun f").unwrap();
        assert!(h.problems.iter().any(|p| p.contains(why)), "{ret}: {:?}", h.problems);
    }
    let src = "@RestController\nclass C {\n @GetMapping fun f(): ResponseEntity<Unit> = x()\n}\n";
    let h = handler(src, "fun f").unwrap();
    assert_eq!((h.returns, h.problems.is_empty()), (None, true));
}

const ORDERS_TS: &str = r#"export async function addItem(transport: Transport, id: number, trace: string, item: NewItem, dryRun?: boolean): Promise<Order> {
  return transport.request<Order>({
    method: "POST",
    path: `/api/orders/${encodeURIComponent(String(id))}/items`,
    query: { dryRun },
    headers: { "X-Trace": trace },
    body: item,
  });
}
"#;

#[test]
fn generates_the_client_in_dependency_order() {
    let c = client_with(ORDERS, "fun addItem", &[MODEL]);
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    assert_eq!(c.route, "POST /api/orders/{id}/items");
    assert_eq!(c.function, ORDERS_TS);
    let names: Vec<_> = c.interfaces.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["NewItem", "Status", "Order"]);
    assert_eq!(
        c.interfaces[0].text,
        "export interface NewItem {\n  sku: string;\n  qty: number;\n  \"unit-price\": number | null;\n}\n"
    );
    assert_eq!(c.interfaces[1].text, "export type Status = \"OPEN\" | \"PAID\";\n");
    assert_eq!(
        c.interfaces[2].text,
        "export interface Order {\n  id: number;\n  status: Status;\n  items: NewItem[];\n  due: string | null;\n  tags: Record<string, string>;\n}\n"
    );
    assert!(c.notes.iter().any(|n| n.contains("Long is a number")));
    assert!(c.notes.iter().any(|n| n.contains("LocalDate is a string")));
    assert!(c.notes.iter().any(|n| n.contains("NewItem is in a request and a response")), "{:?}", c.notes);
    assert!(c.transport.starts_with("export interface Transport {"));
}

#[test]
fn a_request_only_dto_makes_properties_with_a_default_optional() {
    let src =
        "package a\nimport b.Req\n@RestController\nclass C {\n @PostMapping(\"/x\") fun f(@RequestBody r: Req) {}\n}\n";
    let model = "package b\ndata class Req(val a: String, val b: Int = 2)\n";
    let c = client_with(src, "fun f", &[model]);
    assert_eq!(c.interfaces[0].text, "export interface Req {\n  a: string;\n  b?: number;\n}\n");
    assert!(c.function.contains("(transport: Transport, r: Req): Promise<void>"), "{}", c.function);
    assert!(c.function.contains("    body: r,\n"));
}

#[test]
fn maps_collections_nullables_and_names() {
    let src = "package a\nimport b.*\n@RestController\nclass C {\n @GetMapping(\"/x\") fun f(@RequestParam ids: List<Long>, @RequestParam(\"page-size\") pageSize: Int?, @RequestParam default: String): Map<String, List<Int?>?> = x()\n}\n";
    let c = client_with(src, "fun f", &[]);
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    assert_eq!(
        c.function,
        "export async function f(transport: Transport, ids: number[], default_: string, pageSize?: number): Promise<Record<string, (number | null)[] | null>> {\n  return transport.request<Record<string, (number | null)[] | null>>({\n    method: \"GET\",\n    path: \"/x\",\n    query: { ids, \"page-size\": pageSize, default: default_ },\n  });\n}\n"
    );
}

#[test]
fn flags_what_cannot_be_typed_and_never_uses_any() {
    let controller = |ret: &str| {
        format!(
            "package a\nimport b.*\nimport c.*\n@RestController\nclass C {{\n @GetMapping(\"/x\") fun f(): {ret} = x()\n}}\n"
        )
    };
    let model = "package b\nclass Box<T>(val v: T)\nsealed class Shape(val a: Int)\ndata class Node(val next: Node?)\ndata class A(val b: B)\ndata class B(val a: A)\ninterface Marker\ndata class Pair2(val a: Any?)\n";
    let twin_b = "package b\ndata class Twin(val a: Int)\n";
    let twin_c = "package c\ndata class Twin(val a: Int)\n";
    let cases = [
        ("Box<Int>", "generic type Box<Int>"),
        ("Shape", "sealed class"),
        ("Node", "refers to itself"),
        ("A", "refers to itself (A -> B -> A)"),
        ("Marker", "an interface"),
        ("Missing", "is not declared in the project"),
        ("Twin", "is ambiguous"),
        ("Map<Int, String>", "String keys"),
        ("List<*>", "`*` projection"),
    ];
    for (ret, why) in cases {
        let c = client_with(&controller(ret), "fun f", &[model, twin_b, twin_c]);
        assert!(c.problems.iter().any(|p| p.contains(why)), "{ret}: {:?}", c.problems);
        let typed = |t: &str| t.contains(": any") || t.contains("<any>") || t.contains("any[]");
        assert!(!typed(&c.function) && c.interfaces.iter().all(|d| !typed(&d.text)), "{ret}");
    }
    let c = client_with(&controller("Pair2"), "fun f", &[model]);
    assert!(c.problems.is_empty());
    assert!(c.interfaces[0].text.contains("a: unknown | null"), "{}", c.interfaces[0].text);
    assert!(c.notes.iter().any(|n| n.contains("Any is typed unknown")));
}

#[test]
fn two_dtos_with_one_name_collide() {
    let src = "package a\nimport b.Item\nimport c.Other\n@RestController\nclass C {\n @PostMapping fun f(@RequestBody i: Item): Other = x()\n}\n";
    let b = "package b\ndata class Item(val a: Int)\n";
    let c = "package c\ndata class Other(val i: Item)\ndata class Item(val z: String)\n";
    let out = client_with(src, "fun f", &[b, c]);
    assert!(
        out.problems.iter().any(|p| p.contains("the name Item is used by b.Item and c.Item")),
        "{:?}",
        out.problems
    );
}

#[test]
fn imports_decide_between_same_named_classes() {
    let src = "package a\nimport c.Item\n@RestController\nclass C {\n @PostMapping fun f(@RequestBody i: Item) {}\n}\n";
    let b = "package b\ndata class Item(val a: Int)\n";
    let c = "package c\ndata class Item(val z: String)\n";
    let out = client_with(src, "fun f", &[b, c]);
    assert!(out.problems.is_empty(), "{:?}", out.problems);
    assert!(out.interfaces[0].text.contains("z: string"));
}

#[test]
fn json_annotations_rename_and_drop_and_reserved_words_get_an_underscore() {
    let model = "package b\ndata class P(@field:JsonProperty(\"new\") val class_: Int, @get:JsonIgnore val x: Int, val default: Int, private val hidden: Int)\n";
    let src = "package a\nimport b.P\n@RestController\nclass C {\n @PutMapping(\"/p\") fun delete(@RequestBody new: P) {}\n}\n";
    let c = client_with(src, "fun delete", &[model]);
    assert!(c.function.starts_with("export async function delete_(transport: Transport, new_: P)"), "{}", c.function);
    assert_eq!(c.interfaces[0].text, "export interface P {\n  new: number;\n  default: number;\n}\n");
}

#[test]
fn plans_an_insertion_into_a_file_that_has_some_of_it() {
    let c = client_with(ORDERS, "fun addItem", &[MODEL]);
    let s = Syntax::new();
    let plan = |ts: &str| plan_insertion(&c, &s.typescript_declared(ts, false).unwrap());
    let states = |p: &[TsPlanItem]| p.iter().map(|i| (i.name.clone(), i.state.clone())).collect::<Vec<_>>();

    let fresh = plan("// nothing yet\n");
    assert!(fresh.iter().all(|i| i.state == TsItemState::New));
    let all: Vec<String> = fresh.iter().map(|i| i.name.clone()).collect();
    let text = insertion_text(&fresh, &all).unwrap();
    assert!(text.starts_with("export interface Transport {") && text.ends_with("}\n"));
    assert!(text.find("interface NewItem").unwrap() < text.find("interface Order").unwrap());
    assert!(text.find("interface Order").unwrap() < text.find("function addItem").unwrap());

    let same = "interface Transport { request<T>(init: unknown): Promise<T> }\nexport type Status = \"OPEN\" | \"PAID\"\nexport interface NewItem { sku: string; qty: number; \"unit-price\": number | null }\n";
    let p = plan(same);
    let got = states(&p);
    assert_eq!(got[0], ("Transport".into(), TsItemState::Reused));
    assert_eq!(got[1], ("NewItem".into(), TsItemState::Reused));
    assert_eq!(got[2], ("Status".into(), TsItemState::Reused));
    assert_eq!(got[3], ("Order".into(), TsItemState::New));
    let rest = insertion_text(&p, &all).unwrap();
    assert!(
        !rest.contains("interface NewItem")
            && !rest.contains("interface Transport")
            && rest.contains("interface Order")
    );

    let differs =
        "export interface NewItem { sku: number }\nimport { Order } from \"./o\";\nexport const addItem = 1;\n";
    let p = plan(differs);
    let got = states(&p);
    assert!(matches!(&got[1].1, TsItemState::Conflict(_)), "{got:?}");
    assert!(matches!(&got[3].1, TsItemState::Conflict(m) if m.contains("imported")), "{got:?}");
    assert!(matches!(&got[4].1, TsItemState::Conflict(m) if m.contains("already exists")), "{got:?}");
    assert!(insertion_text(&p, &all).unwrap_err().contains("NewItem"));
    assert!(insertion_text(&p, &["Status".into()]).is_err(), "a conflict anywhere stops the insertion");
    assert!(insertion_text(&plan("export interface Other {}\n"), &[]).is_err());
}

const WIDE_CONTROLLER: &str = r#"package a.web

import a.model.*

@RestController
@RequestMapping("/api/items")
class ItemController {
    @PostMapping("/{id}/{kind}")
    fun update(
        @PathVariable id: Long,
        @PathVariable kind: Kind,
        @RequestHeader("X-User-Id") userId: Long,
        @RequestHeader("X-Tags") tags: List<String>,
        @RequestParam ids: List<Int>,
        @RequestParam(required = false) note: String?,
        @RequestParam page: Int = 0,
        @RequestBody body: Payload,
    ): Answer = x()
}
"#;

const WIDE_TS: &str = r#"export async function update(transport: Transport, id: number, kind: Kind, userId: number, tags: string[], ids: number[], body: Payload, note?: string, page?: number): Promise<Answer> {
  return transport.request<Answer>({
    method: "POST",
    path: `/api/items/${encodeURIComponent(String(id))}/${encodeURIComponent(String(kind))}`,
    query: { ids, note, page },
    headers: { "X-User-Id": userId, "X-Tags": tags },
    body,
  });
}
"#;

const WIDE_MODEL: &str = "package a.model\n\nenum class Kind { A, B }\n\ndata class Payload(val labels: Map<String, Int>, val tags: List<String>?, val kind: Kind)\n\ndata class Answer(val ok: Boolean, val ids: List<Long?>)\n";

fn tsc_check(what: &str, c: &TsClient, calls: &str) {
    let Some(tsc) = find_tsc() else {
        ide_core::needs::skipped(
            "tsc",
            &format!("{what}: no TypeScript compiler (set OPENIDEA_TSC to tsc.js, or put tsc on PATH)"),
        );
        return;
    };
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    let mut ts = c.transport.clone();
    for d in &c.interfaces {
        ts.push('\n');
        ts.push_str(&d.text);
    }
    ts.push('\n');
    ts.push_str(&c.function);
    ts.push_str("\nconst seen: Parameters<Transport[\"request\"]>[0][] = [];\nconst transport: Transport = {\n  request: async <T>(init: Parameters<Transport[\"request\"]>[0]) => {\n    seen.push(init);\n    return {} as T;\n  },\n};\nasync function main(): Promise<void> {\n");
    ts.push_str(calls);
    ts.push_str("  console.log(seen.length);\n}\nmain();\n");
    let dir = std::env::temp_dir().join(format!("kotlin-ts-{}-{what}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("client.ts");
    std::fs::write(&file, ts).unwrap();
    let out = tsc_command(&tsc)
        .args(["--noEmit", "--strict", "--target", "es2020", "--lib", "es2020,dom"])
        .arg(&file)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{what}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `tsc --noEmit --strict` on generated clients with a fixture transport; skipped (and said so) without a
/// TypeScript compiler.
#[test]
fn the_generated_client_passes_tsc_strict() {
    let c = client_with(ORDERS, "fun addItem", &[MODEL]);
    tsc_check(
        "orders",
        &c,
        "  const order: Order = await addItem(transport, 7, \"t-1\", { sku: \"a\", qty: 1, \"unit-price\": null }, true);\n  const status: Status = order.status;\n  console.log(status);\n",
    );
    let wide = client_with(WIDE_CONTROLLER, "fun update", &[WIDE_MODEL]);
    assert!(wide.problems.is_empty(), "{:?}", wide.problems);
    assert_eq!(wide.function, WIDE_TS);
    let types: Vec<&str> = wide.interfaces.iter().map(|d| d.text.as_str()).collect();
    assert_eq!(
        types,
        [
            "export type Kind = \"A\" | \"B\";\n",
            "export interface Payload {\n  labels: Record<string, number>;\n  tags: string[] | null;\n  kind: Kind;\n}\n",
            "export interface Answer {\n  ok: boolean;\n  ids: (number | null)[];\n}\n",
        ]
    );
    tsc_check(
        "wide",
        &wide,
        "  const a: Answer = await update(transport, 1, \"A\", 2, [\"x\"], [1, 2], { labels: { a: 1 }, tags: null, kind: \"B\" });\n  await update(transport, 1, \"B\", 2, [], [], { labels: {}, tags: [\"t\"], kind: \"A\" }, \"n\", 3);\n  console.log(a.ids);\n",
    );
}

fn kt(body: &str) -> String {
    format!("package a\nimport b.*\n@RestController\n@RequestMapping(\"/api/orders\")\nclass C {{\n{body}\n}}\n")
}

fn client_of(controller: &str, model: &str) -> TsClient {
    client_with(controller, "fun f", &[model])
}

#[test]
fn several_positional_paths_and_constant_names_are_refused_or_flagged() {
    let err = handler(&kt("@GetMapping(\"/a\", \"/b\") fun f() {}"), "fun f").unwrap_err();
    assert!(err.contains("several paths"), "{err}");
    for param in [
        "@RequestHeader(HttpHeaders.AUTHORIZATION) auth: String",
        "@RequestParam(Params.PAGE) p: Int",
        "@PathVariable(IDS.X) id: Int",
    ] {
        let h = handler(&kt(&format!("@GetMapping(\"/x/{{id}}\") fun f({param}) {{}}")), "fun f").unwrap();
        assert!(h.problems.iter().any(|p| p.contains("not a string literal")), "{param}: {:?}", h.problems);
    }
    let model = "package b\ndata class P(@JsonProperty(NAME) val a: Int)\n";
    let c = client_of(&kt("@GetMapping(\"/x\") fun f(): P = x()"), model);
    assert!(c.problems.iter().any(|p| p.contains("@JsonProperty name")), "{:?}", c.problems);
}

#[test]
fn keeps_the_trailing_slash_of_the_method_path() {
    let h = handler(&kt("@PostMapping(\"/\") fun f() {}"), "fun f").unwrap();
    assert_eq!(h.path, "/api/orders/");
    let h = handler(&kt("@PostMapping(\"/x\") fun f() {}"), "fun f").unwrap();
    assert_eq!(h.path, "/api/orders/x");
    assert_eq!(join_paths("", ""), "/");
}

#[test]
fn a_regex_in_a_path_variable_is_no_wildcard_but_a_catch_all_is() {
    let src = kt("@GetMapping(\"/{slug:[a-z0-9-]*}\") fun f(@PathVariable slug: String) {}");
    let h = handler(&src, "fun f").unwrap();
    assert!(h.problems.is_empty(), "{:?}", h.problems);
    let err = handler(&kt("@GetMapping(\"/{*path}\") fun f(@PathVariable path: String) {}"), "fun f").unwrap_err();
    assert!(err.contains("wildcard"), "{err}");
}

#[test]
fn kotlin_defaults_make_parameters_optional_and_odd_parameters_are_flagged() {
    let h = handler(&kt("@GetMapping(\"/x\") fun f(@RequestParam page: Int = 0, @RequestParam q: String) {}"), "fun f")
        .unwrap();
    let kinds: Vec<_> = h.params.iter().map(|p| p.kind.clone()).collect();
    assert_eq!(
        kinds,
        [
            ParamKind::Query { name: "page".into(), optional: true },
            ParamKind::Query { name: "q".into(), optional: false }
        ]
    );
    let h =
        handler(&kt("@GetMapping(\"/x/{id}\") fun f(@PathVariable(required = false) id: Long?) {}"), "fun f").unwrap();
    assert!(h.problems.iter().any(|p| p.contains("cannot be nullable")), "{:?}", h.problems);
    let h = handler(&kt("@PostMapping(\"/x\") fun f(e: HttpEntity<NewItem>) {}"), "fun f").unwrap();
    assert!(h.problems.iter().any(|p| p.contains("HttpEntity")), "{:?}", h.problems);
    let c = client_of(&kt("@GetMapping(\"/x\") fun f(@RequestParam ids: List<Int?>) {}"), "package b\n");
    assert!(c.problems.iter().any(|p| p.contains("fit in a path")), "{:?}", c.problems);
    let c = client_with(&kt("@GetMapping(\"/x\") fun `do-it`() {}"), "fun `do-it`", &[]);
    assert!(c.problems.iter().any(|p| p.contains("valid TypeScript identifier")), "{:?}", c.problems);
}

#[test]
fn a_non_string_header_fits_the_transport() {
    let c = client_of(&kt("@GetMapping(\"/x\") fun f(@RequestHeader(\"X-User-Id\") userId: Long) {}"), "package b\n");
    assert!(c.function.contains("headers: { \"X-User-Id\": userId }"), "{}", c.function);
    assert!(c.transport.contains("headers?: Record<string, string | number | boolean"), "{}", c.transport);
}

#[test]
fn a_project_class_hides_a_builtin_of_the_same_name() {
    let model =
        "package shop.model\nimport java.time.LocalDate\ndata class Period(val from: LocalDate, val to: LocalDate)\n";
    let src = "package a\nimport shop.model.Period\n@RestController\nclass C {\n @GetMapping(\"/p\") fun f(): Period = x()\n}\n";
    let c = client_of(src, model);
    assert_eq!(c.interfaces[0].text, "export interface Period {\n  from: string;\n  to: string;\n}\n");
    assert!(!c.notes.iter().any(|n| n.contains("Period is a string")), "{:?}", c.notes);
}

#[test]
fn an_aliased_import_resolves_to_the_declared_name() {
    let src = "package a\nimport b.Order as OrderDto\n@RestController\nclass C {\n @GetMapping(\"/p\") fun f(): OrderDto = x()\n}\n";
    let c = client_of(src, "package b\ndata class Order(val id: Int)\n");
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    assert_eq!(c.interfaces[0].name, "Order");
    assert!(c.function.contains("Promise<Order>"), "{}", c.function);
}

#[test]
fn nested_classes_inherited_properties_and_json_changes_are_flagged() {
    let ret = |ty: &str| {
        format!("package a\nimport b.*\n@RestController\nclass C {{\n @GetMapping(\"/p\") fun f(): {ty} = x()\n}}\n")
    };
    let nested = "package b\ndata class Order(val item: Item) {\n data class Item(val sku: String)\n}\ndata class Item(val id: Long)\n";
    let c = client_of(&ret("Order"), nested);
    assert!(c.problems.iter().any(|p| p.contains("declared inside a class")), "{:?}", c.problems);
    let inherited =
        "package b\nopen class Audited { val createdAt: Long = 0 }\ndata class Order(val id: Long) : Audited()\n";
    let c = client_of(&ret("Order"), inherited);
    assert!(c.problems.iter().any(|p| p.contains("superclass")), "{:?}", c.problems);
    let naming = "package b\n@JsonNaming(PropertyNamingStrategies.SnakeCaseStrategy::class)\ndata class Order(val fooBar: Int)\n";
    let c = client_of(&ret("Order"), naming);
    assert!(c.problems.iter().any(|p| p.contains("JsonNaming")), "{:?}", c.problems);
    let value = "package b\nenum class Order { A; @JsonValue fun code() = 1 }\n";
    let c = client_of(&ret("Order"), value);
    assert!(c.problems.iter().any(|p| p.contains("JsonValue")), "{:?}", c.problems);
    let entries = "package b\nenum class Status { @JsonProperty(\"open\") OPEN, PAID }\n";
    let c = client_of(&ret("Status"), entries);
    assert_eq!(c.interfaces[0].text, "export type Status = \"open\" | \"PAID\";\n");
    let record = "package b\ndata class Record(val a: Int)\n";
    let c = client_of(&ret("Record"), record);
    assert!(c.problems.iter().any(|p| p.contains("named like")), "{:?}", c.problems);
}

#[test]
fn second_round_findings_are_flagged_or_typed_right() {
    let ret = |ty: &str| {
        format!("package a\nimport b.*\n@RestController\nclass C {{\n @GetMapping(\"/p\") fun f(): {ty} = x()\n}}\n")
    };
    // A renamed enum is right in a body or response, wrong in a query, path or header.
    let renamed = "package b\nenum class Status { @JsonProperty(\"open\") OPEN }\n";
    let q = kt("@GetMapping(\"/x\") fun f(@RequestParam status: Status) {}");
    let c = client_of(&q, renamed);
    assert!(c.problems.iter().any(|p| p.contains("JSON names that differ")), "{:?}", c.problems);
    let c = client_of(&ret("Status"), renamed);
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    let constant = "package b\nenum class Status { @JsonProperty(Codes.OPEN) OPEN }\n";
    let c = client_of(&ret("Status"), constant);
    assert!(c.problems.iter().any(|p| p.contains("not a string literal")), "{:?}", c.problems);
    // A nested class or an import the project does not declare hides the built-in of its name.
    let nested = "package b\nimport java.time.LocalDate\ndata class Booking(val period: Period) { data class Period(val from: LocalDate) }\n";
    let c = client_of(&ret("Booking"), nested);
    assert!(c.problems.iter().any(|p| p.contains("declared inside a class")), "{:?}", c.problems);
    let src =
        "package a\nimport legacy.Period\n@RestController\nclass C {\n @GetMapping(\"/p\") fun f(): Period = x()\n}\n";
    let c = client_of(src, "package b\n");
    assert!(c.problems.iter().any(|p| p.contains("not declared")), "{:?}", c.problems);
    // @JsonIgnoreProperties(ignoreUnknown) changes nothing, naming properties does.
    let ignore = "package b\n@JsonIgnoreProperties(ignoreUnknown = true)\ndata class Req(val a: Int)\n";
    let c = client_of(&ret("Req"), ignore);
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    let named = "package b\n@JsonIgnoreProperties(\"a\")\ndata class Req(val a: Int)\n";
    let c = client_of(&ret("Req"), named);
    assert!(c.problems.iter().any(|p| p.contains("JsonIgnoreProperties")), "{:?}", c.problems);
}

#[test]
fn property_level_json_annotations_are_respected() {
    let ret = |ty: &str| {
        format!("package a\nimport b.*\n@RestController\nclass C {{\n @GetMapping(\"/p\") fun f(): {ty} = x()\n}}\n")
    };
    let body =
        "package a\nimport b.*\n@RestController\nclass C {\n @PostMapping(\"/p\") fun f(@RequestBody r: P) {}\n}\n";
    let ignores = "package b\ndata class P(@JsonIgnoreProperties(\"passwordHash\") val owner: Int)\n";
    let c = client_of(&ret("P"), ignores);
    assert!(c.problems.iter().any(|p| p.contains("JsonIgnoreProperties")), "{:?}", c.problems);
    let serial = "package b\ndata class P(@SerialName(\"unit_price\") val unitPrice: Int)\nenum class E { @SerialName(\"open\") OPEN }\n";
    let c = client_of(&ret("P"), serial);
    assert_eq!(c.interfaces[0].text, "export interface P {\n  unit_price: number;\n}\n");
    let c = client_of(&ret("E"), serial);
    assert_eq!(c.interfaces[0].text, "export type E = \"open\";\n");
    let constant = "package b\ndata class P(@SerialName(NAME) val unitPrice: Int)\n";
    let c = client_of(&ret("P"), constant);
    assert!(c.problems.iter().any(|p| p.contains("not a string literal")), "{:?}", c.problems);
    let include = "package b\n@JsonInclude(JsonInclude.Include.NON_NULL)\ndata class P(val a: String?, val b: String, @JsonInclude(value = JsonInclude.Include.ALWAYS) val c: Int?)\ndata class Q(val a: String?, @JsonInclude(JsonInclude.Include.NON_EMPTY) val b: String?)\n";
    let c = client_of(&ret("P"), include);
    assert_eq!(
        c.interfaces[0].text,
        "export interface P {\n  a?: string | null;\n  b: string;\n  c: number | null;\n}\n"
    );
    let c = client_of(&ret("Q"), include);
    assert_eq!(c.interfaces[0].text, "export interface Q {\n  a: string | null;\n  b?: string | null;\n}\n");
    let write =
        "package b\ndata class P(@JsonProperty(access = JsonProperty.Access.WRITE_ONLY) val password: String)\n";
    let c = client_of(&ret("P"), write);
    assert!(c.problems.iter().any(|p| p.contains("WRITE_ONLY")), "{:?}", c.problems);
    let c = client_of(body, write);
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    let read = "package b\ndata class P(@JsonProperty(access = JsonProperty.Access.READ_ONLY) val id: Long)\n";
    let c = client_of(body, read);
    assert!(c.problems.iter().any(|p| p.contains("READ_ONLY")), "{:?}", c.problems);
    let c = client_of(&ret("P"), read);
    assert!(c.problems.is_empty(), "{:?}", c.problems);
}

#[test]
fn a_reexported_transport_is_no_declaration() {
    let c = client_with(ORDERS, "fun addItem", &[MODEL]);
    let s = Syntax::new();
    let plan =
        plan_insertion(&c, &s.typescript_declared("export type { Transport } from \"./transport\";\n", false).unwrap());
    assert!(matches!(&plan[0].state, TsItemState::Conflict(m) if m.contains("re-exported")), "{:?}", plan[0].state);
}

#[test]
fn finds_what_a_typescript_file_declares_however_it_says_so() {
    let s = Syntax::new();
    let names = |ts: &str, tsx: bool| -> Vec<String> {
        s.typescript_declared(ts, tsx).unwrap().into_iter().map(|d| d.name).collect()
    };
    assert_eq!(names("export { Order } from \"./types\";\n", false), ["Order"]);
    assert_eq!(names("export type { Order as Item } from \"./types\";\n", false), ["Item"]);
    assert_eq!(names("export const { addItem, b: other } = api;\n", false), ["addItem", "other"]);
    assert_eq!(names("export namespace Api {}\ndeclare function g(): void;\n", false), ["Api", "g"]);
    assert_eq!(names("import fs = require(\"fs\");\n", false), ["fs"]);
    assert_eq!(names("export const A = <div />;\n", true), ["A"]);
    let err = s.typescript_declared("export const = ;\n", false).unwrap_err();
    assert!(err.contains("syntax errors"), "{err}");
}

fn find_tsc() -> Option<Vec<String>> {
    if let Some(js) = std::env::var_os("OPENIDEA_TSC") {
        return Some(vec!["node".into(), js.to_string_lossy().into_owned()]);
    }
    let fixtures = ["ts-app", "js-app"].map(|f| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../fixtures/{f}/node_modules/typescript/bin/tsc"))
    });
    if let Some(js) = fixtures.iter().find(|p| p.is_file()) {
        return Some(vec!["node".into(), js.to_string_lossy().into_owned()]);
    }
    let on_path =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join("tsc").is_file())).unwrap_or(false);
    on_path.then(|| vec!["tsc".to_owned()])
}

fn tsc_command(tsc: &[String]) -> std::process::Command {
    let mut c = std::process::Command::new(&tsc[0]);
    c.args(&tsc[1..]);
    c
}
