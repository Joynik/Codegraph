use codegraph::Index;
use std::fs;

#[test]
fn dart_flutter_routes_calls_and_keeps_callbacks_separate() {
    let dir = tempfile::tempdir().unwrap();
    let root = &dir.path().canonicalize().unwrap();
    fs::create_dir(root.join("lib")).unwrap();
    fs::write(root.join("pubspec.yaml"), "name: demo\n").unwrap();
    fs::write(
        root.join("lib/card.dart"),
        r#"
 class Card extends StatelessWidget {
 const Card();
 const Card.small();
 void save(){}
 Widget build(BuildContext context) => Button(onPressed: save);
 }
 void hidden(){}
 void _private(){}
 "#,
    )
    .unwrap();
    fs::write(
        root.join("lib/main.dart"),
        r#"
 import 'package:demo/card.dart' hide hidden;
 void main(Card card) {
 const Card();
 const Card.small();
 card.save();
 Card().save();
 hidden();
 _private();
 }
 "#,
    )
    .unwrap();
    Index::refresh(root).unwrap();
    let idx = Index::require(root).unwrap();
    let g = idx.graph().unwrap();
    let lookup = |s: &str| g.definitions().find(|(_, f)| f.label() == s).unwrap().1;
    let main = lookup("main");
    let links: Vec<_> = main
        .calls
        .iter()
        .map(|c| c.to.map(|id| g.function(id).label()).unwrap_or_default())
        .collect();
    assert_eq!(
        links,
        [
            "Card",
            "Card.small",
            "Card.save",
            "Card.save",
            "Card",
            "",
            ""
        ]
    );
    let cb = lookup("Card.build")
        .calls
        .iter()
        .find(|c| c.callback)
        .unwrap();
    assert_eq!(g.function(cb.to.unwrap()).label(), "Card.save");
    assert!(g.files.iter().any(|m| {
        m.relations
            .iter()
            .any(|r| r.kind == "extends" && r.detail == "StatelessWidget")
    }));
}

#[test]
fn dart_rejects_ambiguous_imports_and_external_packages() {
    let dir = tempfile::tempdir().unwrap();
    let root = &dir.path().canonicalize().unwrap();
    fs::create_dir(root.join("lib")).unwrap();
    fs::write(root.join("pubspec.yaml"), "name: demo\n").unwrap();
    for file in ["a", "b", "c"] {
        fs::write(
            root.join(format!("lib/{file}.dart")),
            format!("void f(){{}} void {file}(){{}}"),
        )
        .unwrap();
    }
    fs::write(root.join("lib/main_test.dart"),"import 'a.dart'; import 'b.dart'; import 'package:other/c.dart'; void main(){ f(); c(); a(); }").unwrap();
    Index::refresh(root).unwrap();
    let idx = Index::require(root).unwrap();
    let g = idx.graph().unwrap();
    let f = g.definitions().find(|(_, f)| f.name == "main").unwrap().1;
    assert!(f.test);
    assert_eq!(
        f.calls.iter().map(|c| c.to.is_some()).collect::<Vec<_>>(),
        [false, false, true]
    );
}

#[test]
fn dart_generated_parts_require_a_matching_library() {
    let d = tempfile::tempdir().unwrap();
    let root = &d.path().canonicalize().unwrap();
    fs::write(root.join("db.dart"), "part 'db.g.dart';").unwrap();
    fs::write(
        root.join("db.g.dart"),
        "part of 'db.dart'; class Row { Row.insert(); }",
    )
    .unwrap();
    fs::write(
        root.join("main.dart"),
        "import 'db.dart'; void main(){ Row.insert(); }",
    )
    .unwrap();
    let target = || {
        Index::refresh(root).unwrap();
        let idx = Index::require(root).unwrap();
        let g = idx.graph().unwrap();
        let main = g.definitions().find(|(_, f)| f.name == "main").unwrap().1;
        main.calls[0].to.map(|id| g.function(id).label())
    };
    assert_eq!(target().as_deref(), Some("Row.insert"));
    fs::write(root.join("db.dart"), "// Removed generated part").unwrap();
    assert!(target().is_none());
}

fn links(files: &[(&str, &str)], name: &str) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    let root = &d.path().canonicalize().unwrap();
    for (path, text) in files {
        fs::write(root.join(path), text).unwrap();
    }
    Index::refresh(root).unwrap();
    let index = Index::require(root).unwrap();
    let g = index.graph().unwrap();
    let f = g.definitions().find(|(_, f)| f.label() == name).unwrap().1;
    f.calls
        .iter()
        .filter_map(|c| {
            c.to.map(|id| {
                format!(
                    "{}{}",
                    if c.callback { "callback " } else { "" },
                    g.function(id).label()
                )
            })
        })
        .collect()
}

#[test]
fn dart_tracks_rebinding_chains_and_async_returns() {
    let files = [(
        "main.dart",
        r#"
 class A { B next()=>B(); void run(){} }
 class B { A next()=>A(); void run(){} }
 Future<B> fetch() async=>B();
 void main() async {var x=A(); final y=x; y.next().run(); dynamic z=x; z=B(); z.run(); (await fetch()).run(); }
 "#,
    )];
    let l = links(&files, "main");
    assert_eq!(l.iter().filter(|s| *s == "B.run").count(), 3, "{l:?}");
    assert!(!l.contains(&"A.run".into()));
}

#[test]
fn dart_resolves_scoped_callbacks_and_extensions() {
    let files = [
        (
            "palette.dart",
            "enum P { blue } extension Colors on P { void paint(){} }",
        ),
        (
            "main.dart",
            r#"
 import 'palette.dart';
 class Widget { final void Function(P p) colorFor; Widget({required this.colorFor}); }
 void main(){ Widget(colorFor:(palette)=>palette.paint()); }
 "#,
        ),
    ];
    let l = links(&files, "main");
    assert!(l.contains(&"Colors.paint".into()), "{l:?}");
}

#[test]
fn dart_resolves_drift_generated_receivers_across_prefixed_parts() {
    let files = [
        ("db.dart", "part 'db.g.dart'; class Db extends Base {}"),
        (
            "db.g.dart",
            "part of 'db.dart'; class Base {final Row rows=Row();} class Row{Row(); Row.insert(); void save(){}}",
        ),
        (
            "main.dart",
            "import 'db.dart' as db; void main(db.Db data){db.Row.insert(); data.rows.save();}",
        ),
    ];
    let l = links(&files, "main");
    assert!(
        l.contains(&"Row.insert".into()) && l.contains(&"Row.save".into()),
        "{l:?}"
    );
}

#[test]
fn dart_distinguishes_provider_state_notifier_and_callback() {
    let files = [
        (
            "provider.dart",
            "class State {void paint(){}} class Actions {void save(){}} final model=NotifierProvider<Actions,State>(()=>Actions());",
        ),
        (
            "main.dart",
            r#"
 import 'provider.dart';
 void main(ref){final actions=ref.read(model.notifier); actions.save(); ref.watch(model).paint(); Button(onPressed:actions.save);}
 "#,
        ),
    ];
    let l = links(&files, "main");
    assert_eq!(l, ["Actions.save", "State.paint", "callback Actions.save"]);
}

#[test]
fn dart_captures_outer_bindings_without_leaking_shadows() {
    let files = [(
        "main.dart",
        "class A {void go(){}} class B {void go(){}} void main(){final a=A(); {final a=B(); a.go();} void inner(){a.go();} }",
    )];
    assert_eq!(links(&files, "inner"), ["A.go"]);
}

#[test]
fn dart_checks_container_reads_notifier_state_and_enum_iteration() {
    let files = [(
        "app.dart",
        r#"
 enum Choice { one, two }
 extension Label on Choice { void show(){} }
 class Model {Model replace()=>Model();}
 class Controller extends Notifier<Model> {void change(){state=state.replace();}}
 final settings=NotifierProvider<Controller,Model>(()=>Controller());
 void main(){
   final container=ProviderScope.containerOf(context);
   container.read(settings.notifier).change();
   for(final choice in Choice.values){choice.show();}
 }
 "#,
    )];
    assert_eq!(links(&files, "Controller.change"), ["Model.replace"]);
    assert_eq!(links(&files, "main"), ["Controller.change", "Label.show"]);
}

#[test]
fn dart_disagreed_branches_and_unrelated_containers_stay_unresolved() {
    let files = [(
        "app.dart",
        r#"
 class A {void run(){}}
 class B {void run(){}}
 class Other {}
 final source=Provider<A>((ref)=>A());
 void main(bool flag){
   dynamic item=A();
   if(flag){item=B();}
   item.run();
   final ref=Other();
   ref.read(source).run();
   final unknown=flag?A():B();
   unknown.run();
 }
 "#,
    )];
    assert!(!links(&files, "main").iter().any(|s| s.ends_with(".run")));
}

#[test]
fn dart_loop_joins_preserve_imported_types_and_explicit_super_calls() {
    let files = [
        ("base.dart", "class Base {Base next()=>this; void run(){}}"),
        (
            "app.dart",
            r#"
 import 'base.dart';
 class Derived extends Base {void run(){super.run();}}
 void main(){var item=Base(); for(var i=0;i<3;i++){item=item.next();} item.run();}
 "#,
        ),
    ];
    assert_eq!(links(&files, "Derived.run"), ["Base.run"]);
    assert_eq!(links(&files, "main"), ["Base", "Base.next", "Base.run"]);
}

#[test]
fn review_dart_this_field_and_aliases() {
    let files = [
        ("a.dart", "void helper(){}"),
        (
            "main.dart",
            "import 'a.dart' as a; import 'a.dart' as b; class B {void save(){}} class A { final B b1=B(); void save(){this.b1.save(); a.helper(); b.helper();} }",
        ),
    ];
    assert_eq!(links(&files, "A.save"), ["B.save", "helper", "helper"]);
}

#[test]
fn direct_library_call_rejects_foreign_part() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    fs::write(
        root.join("db.dart"),
        "part 'db.g.dart'; void f(){Row.insert();}",
    )
    .unwrap();
    fs::write(
        root.join("db.g.dart"),
        "part of 'other.dart'; class Row { Row.insert(); }",
    )
    .unwrap();
    Index::refresh(&root).unwrap();
    let index = Index::require(&root).unwrap();
    let g = index.graph().unwrap();
    let f = g.definitions().find(|(_, f)| f.name == "f").unwrap().1;
    assert!(f.calls[0].to.is_none());
}

#[test]
fn part_shares_imports_and_private_methods() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    fs::write(
        root.join("lib.dart"),
        "import 'tools.dart'; part 'p.dart'; class Store {void _save(){}}",
    )
    .unwrap();
    fs::write(root.join("tools.dart"), "void helper(){}").unwrap();
    fs::write(
        root.join("p.dart"),
        "part of 'lib.dart'; void run(Store s){helper(); s._save();}",
    )
    .unwrap();
    let index = Index::isolated(&root).unwrap();
    let g = index.graph().unwrap();
    let f = g.definitions().find(|(_, f)| f.name == "run").unwrap().1;
    assert_eq!(
        f.calls
            .iter()
            .filter_map(|c| c.to.map(|id| g.function(id).label()))
            .collect::<Vec<_>>(),
        ["helper", "Store._save"]
    );
}

fn inspect(source: &str, check: impl FnOnce(&codegraph::graph::Graph)) {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    fs::write(root.join("main.dart"), source).unwrap();
    Index::refresh(&root).unwrap();
    let idx = Index::require(&root).unwrap();
    let graph = idx.graph().unwrap();
    check(graph);
}

#[test]
fn dart_initializer_calls_and_deferred_builders() {
    inspect(
        r#"
class Store { Store(); void save(){} }
class Holder { final store = Store(); static final other = Store(); }
final db = Store();
final provider = Provider<Store>((ref) {
 final s = ref.watch(source);
 s.save();
 return Store();
});
final source = Provider<Store>((ref)=>Store());
void main(){ consume(db,provider); }
"#,
        |g| {
            for name in [
                "db",
                "Holder.store",
                "Holder.other",
                "provider",
                "source",
                "main",
            ] {
                let f = g.definitions().find(|(_, f)| f.label() == name).unwrap().1;
                let calls = f
                    .calls
                    .iter()
                    .filter_map(|c| Some((g.function(c.to?).label(), c.callback, c.lambda_body)))
                    .collect::<Vec<_>>();
                match name {
                    "provider" => assert_eq!(
                        calls,
                        [
                            ("Store.save".into(), true, true),
                            ("Store".into(), true, true)
                        ]
                    ),
                    "source" => assert_eq!(calls, [("Store".into(), true, true)]),
                    "main" => assert!(calls.is_empty(), "{calls:?}"),
                    _ => assert_eq!(calls, [("Store".into(), false, false)]),
                }
            }
        },
    );
}

#[test]
fn dart_super_and_type_arguments() {
    inspect(
        r#"
class Base<T> { Base(); Base.named(); void run(){} }
class Child extends Base<int> { Child():super(); Child.named():super.named(); }
void main(){Base<int>(); Base<int>.named(); new Base<int>.named(); Base<int>().run();}
"#,
        |g| {
            for (name, expected) in [
                ("Child", vec!["Base"]),
                ("Child.named", vec!["Base.named"]),
                (
                    "main",
                    vec!["Base", "Base.named", "Base.named", "Base.run", "Base"],
                ),
            ] {
                let f = g.definitions().find(|(_, f)| f.label() == name).unwrap().1;
                assert_eq!(
                    f.calls
                        .iter()
                        .filter_map(|c| Some(g.function(c.to?).label()))
                        .collect::<Vec<_>>(),
                    expected,
                    "{name}"
                );
            }
        },
    );
}

#[test]
fn dart_function_arguments_reject_shadowed_names_and_getters() {
    inspect(
        r#"
class A { void save(){} int get size=>1; }
void shadow(){}
void run(){}
void main(A a, int shadow){ submit(shadow,a.size,a.save,run,separatorBuilder:a.save, custom:run); }
"#,
        |g| {
            let f = g
                .definitions()
                .find(|(_, f)| f.label() == "main")
                .unwrap()
                .1;
            let calls = f
                .calls
                .iter()
                .filter_map(|c| Some((g.function(c.to?).label(), c.callback)))
                .collect::<Vec<_>>();
            assert_eq!(
                calls,
                [
                    ("A.save".into(), true),
                    ("run".into(), true),
                    ("A.save".into(), true),
                    ("run".into(), true)
                ]
            );
        },
    );
}

#[test]
fn dart_routes_follow_only_literal_paths_and_returned_widgets() {
    inspect(
        r#"
import 'package:go_router/go_router.dart';
class Home {const Home();}
class Profile {Profile(String id);}
final router=GoRouter(routes:[
 GoRoute(path:'/', builder: (_,_)=>const Home(), routes:[
 GoRoute(path:'user/:id', builder: (_,s){return Profile(s.id);})]),
 GoRoute(path:dynamicPath, builder: (_,_)=>const Home()),
 GoRoute(path:'/other',builder: (_,s)=>s.ok?const Home():Profile(s.id)),
]);
"#,
        |g| {
            let routes = g
                .files
                .iter()
                .flat_map(|m| &m.relations)
                .filter(|r| r.kind == "route")
                .map(|r| (r.symbol.as_str(), r.detail.as_str()))
                .collect::<Vec<_>>();
            assert_eq!(routes, [("Home", "/"), ("Profile", "user/:id")]);
        },
    );
}

#[test]
fn dart_member_values_do_not_become_constructor_callbacks() {
    inspect(
        r#"
class Timer {
  final int? countdown;
  Timer():countdown=null;
  factory Timer.countdown()=>Timer();
  void send(){ take(countdown); }
}
void submit(Timer t) { take(t.countdown, Timer.countdown, Timer); }
"#,
        |g| {
            let calls = |label: &str| {
                g.definitions()
                    .find(|(_, f)| f.label() == label)
                    .unwrap()
                    .1
                    .calls
                    .iter()
                    .filter_map(|c| Some(g.function(c.to?).label()))
                    .collect::<Vec<_>>()
            };
            assert!(calls("Timer.send").is_empty());
            assert_eq!(calls("submit"), ["Timer.countdown"]);
        },
    );
}

#[test]
fn dart_routes_and_initializer_targets_refresh_after_edits() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let path = root.join("main.dart");
    let read = |base: &std::path::Path| {
        Index::refresh(base).unwrap();
        let idx = Index::require(base).unwrap();
        let g = idx.graph().unwrap();
        let route = g
            .files
            .iter()
            .flat_map(|m| &m.relations)
            .find(|r| r.kind == "route")
            .unwrap();
        let f = g.definitions().find(|(_, f)| f.name == "screen").unwrap().1;
        let targets = f
            .calls
            .iter()
            .filter_map(|c| Some(g.function(c.to?).label()))
            .collect::<Vec<_>>();
        (route.symbol.clone(), route.detail.clone(), targets)
    };
    let original = "import 'package:go_router/go_router.dart' as go; class Home{} final screen=go.GoRoute(path:'/',builder:(_,_)=>Home());";
    fs::write(&path, original).unwrap();
    assert_eq!(
        read(&root),
        ("Home".into(), "/".into(), vec!["Home".into()])
    );
    let changed = original
        .replace("Home", "Settings")
        .replace("'/'", "'/settings'");
    fs::write(&path, &changed).unwrap();
    let refreshed = read(&root);
    assert_eq!(
        refreshed,
        (
            "Settings".into(),
            "/settings".into(),
            vec!["Settings".into()]
        )
    );
    let fresh = tempfile::tempdir().unwrap();
    fs::write(fresh.path().join("main.dart"), changed).unwrap();
    assert_eq!(refreshed, read(&fresh.path().canonicalize().unwrap()));
}

#[test]
fn dart_local_functions_and_route_names_stay_scoped() {
    inspect(
        r#"
class Home {}
final first=Provider((ref){void save(){} ref.onDispose(save);});
final second=Provider((ref){ref.onDispose(save);});
final other=GoRoute(path:'/unknown', builder: (_,_)=>Home());
"#,
        |g| {
            assert!(
                !g.files
                    .iter()
                    .flat_map(|m| &m.relations)
                    .any(|r| r.kind == "route")
            );
            let targets = |name: &str| {
                g.definitions()
                    .find(|(_, f)| f.name == name)
                    .unwrap()
                    .1
                    .calls
                    .iter()
                    .filter_map(|c| c.to)
                    .count()
            };
            assert_eq!(targets("first"), 1);
            assert_eq!(targets("second"), 0);
        },
    );
}

#[test]
fn dart_stage_two_barrels_respect_filters_cycles_and_ambiguity() {
    let files = [
        (
            "impl.dart",
            "class Visible { void go() {} } void hidden() {} void other() {} void _secret() {}",
        ),
        (
            "mid.dart",
            "export 'api.dart'; export 'impl.dart' hide hidden;",
        ),
        (
            "api.dart",
            "export 'mid.dart' show Visible, hidden, _secret;",
        ),
        (
            "main.dart",
            "import 'api.dart' as api; void main(){ api.Visible v = api.Visible(); v.go(); api.other(); api.hidden(); api._secret(); }",
        ),
    ];
    assert_eq!(links(&files, "main"), ["Visible", "Visible.go"]);
    let ambiguous = [
        ("a.dart", "class A { void go() {} }"),
        ("b.dart", "class A { void go() {} }"),
        ("both.dart", "export 'a.dart'; export 'b.dart';"),
        (
            "main.dart",
            "import 'both.dart'; void main(A a){ A(); a.go(); }",
        ),
    ];
    assert!(links(&ambiguous, "main").is_empty());
}

#[test]
fn dart_stage_two_cascades_keep_the_original_receiver() {
    let files = [(
        "main.dart",
        "class X { X chain()=>this; void a() {} void b() {} } void main(X? x){ x?..a()..b(); final y=X()..chain().a()..b(); y.a(); }",
    )];
    let l = links(&files, "main");
    assert_eq!(l.iter().filter(|s| *s == "X.a").count(), 3, "{l:?}");
    assert_eq!(l.iter().filter(|s| *s == "X.b").count(), 2, "{l:?}");
    assert!(l.contains(&"X.chain".into()));
}

#[test]
fn dart_stage_two_primary_and_redirecting_constructors() {
    let files = [(
        "main.dart",
        r#"
class Base(int a) {}
class Child(final int value) extends Base {
  this : super(value) { start(); }
  Child.zero() : this(0);
  Child.blank() : this.zero();
  void start() {}
}
class Named.make(int n) {}
void main(){ Child(1); Named.make(1); }
"#,
    )];
    assert_eq!(links(&files, "main"), ["Child", "Named.make"]);
    assert_eq!(links(&files, "Child"), ["Base", "Child.start"]);
    assert_eq!(links(&files, "Child.zero"), ["Child"]);
    assert_eq!(links(&files, "Child.blank"), ["Child.zero"]);
}

#[test]
fn dart_stage_two_mixin_precedence_and_inherited_methods() {
    let files = [
        (
            "base.dart",
            "class Root { void go(){} void fromRoot(){} } mixin First on Root { void go(){} } mixin Last on Root { void go(){} }",
        ),
        (
            "child.dart",
            "import 'base.dart'; class Mid extends Root with First, Last {} class Child extends Mid { void run(){ super.go(); fromRoot(); } }",
        ),
        (
            "main.dart",
            "import 'child.dart'; void main(Child c){ c.go(); c.fromRoot(); }",
        ),
    ];
    assert_eq!(links(&files, "main"), ["Last.go", "Root.fromRoot"]);
    assert_eq!(links(&files, "Child.run"), ["Last.go", "Root.fromRoot"]);
}

#[test]
fn dart_stage_two_generic_results_fields_and_extensions() {
    let files = [
        (
            "types.dart",
            "class Box<T> { final T item; Box(this.item); T read()=>item; } extension Ops<T> on Box<T> { T first()=>item; } T keep<T>(T t)=>t;",
        ),
        ("api.dart", "export 'types.dart';"),
        (
            "main.dart",
            "import 'api.dart'; class A { void run(){} } void main(Box<A> box){ box.item.run(); box.read().run(); box.first().run(); keep<A>(A()).run(); }",
        ),
    ];
    let l = links(&files, "main");
    assert_eq!(l.iter().filter(|s| *s == "A.run").count(), 4, "{l:?}");
    assert!(l.contains(&"Ops.first".into()));
}

#[test]
fn dart_stage_two_constructor_arguments_and_callable_objects() {
    let files = [
        (
            "types.dart",
            "class Work { Work(); Work.named(); void call(){} }",
        ),
        (
            "main.dart",
            "import 'types.dart' as p; void main(p.Work task, void Function() build){ use(p.Work.new); use(p.Work.named); task(); build(); } void build(){}",
        ),
    ];
    assert_eq!(
        links(&files, "main"),
        ["callback Work", "callback Work.named", "Work.call"]
    );
}

#[test]
fn dart_stage_two_generic_callback_and_imported_values() {
    let files = [
        (
            "types.dart",
            "class A { void run() {} } final a=A(); void apply<T>(T value, void Function(T) use){ use(value); }",
        ),
        (
            "main.dart",
            "import 'types.dart'; void main(){ a.run(); apply(A(),(v)=>v.run()); }",
        ),
    ];
    let l = links(&files, "main");
    assert_eq!(l.iter().filter(|s| *s == "A.run").count(), 2, "{l:?}");
}

#[test]
fn dart_stage_two_specialized_extensions_and_inherited_fields() {
    let files = [(
        "main.dart",
        r#"
class Box<T> {}
class A {void run(){}}
extension OnlyInt on Box<int> {void execute() {}}
class Parent { late A item; }
class Child extends Parent { void test(Box<String> b){ item.run(); b.execute(); } }
"#,
    )];
    assert_eq!(links(&files, "Child.test"), ["A.run"]);
}

#[test]
fn dart_stage_two_primary_defaults_and_operator_bodies() {
    let files = [(
        "main.dart",
        r#"
class Value {const Value();}
class Row({final Value item=const Value()}) {
  this { init(); }
  void init(){}
  Row operator +(Row other) => make();
  Row make()=>this;
}
"#,
    )];
    assert_eq!(links(&files, "Row"), ["Value", "Row.init"]);
    assert_eq!(links(&files, "Row.+"), ["Row.make"]);
}

#[test]
fn dart_stage_two_barrel_edit_invalidates_dependent_calls() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("a.dart"), "class X {void run(){}}").unwrap();
    fs::write(root.join("b.dart"), "class X {void run(){}}").unwrap();
    fs::write(
        root.join("main.dart"),
        "import 'api.dart'; void main(X x){x.run();}",
    )
    .unwrap();
    for path in ["a.dart", "b.dart"] {
        fs::write(root.join("api.dart"), format!("export '{path}';")).unwrap();
        Index::refresh(&root).unwrap();
        let idx = Index::require(&root).unwrap();
        let graph = idx.graph().unwrap();
        let (_, main) = graph.definitions().find(|(_, f)| f.name == "main").unwrap();
        let id = main.calls[0].to.unwrap();
        assert_eq!(graph.files[id.0].path.to_str(), Some(path));
    }
}

#[test]
fn dart_stage_two_generated_static_owners_and_external_extensions() {
    let files = [
        (
            "extra.dart",
            "import 'package:other/api.dart'; extension Draw on Canvas { void draw(){} }",
        ),
        (
            "main.dart",
            "import 'package:other/api.dart'; import 'extra.dart'; class $$Refs {static void helper(){}} void main(Canvas c){ $$Refs.helper(); c.draw(); }",
        ),
        (
            "foreign.dart",
            "import 'package:another/api.dart'; import 'extra.dart'; void unrelated(Canvas c){ c.draw(); }",
        ),
    ];
    assert_eq!(links(&files, "main"), ["$$Refs.helper", "Draw.draw"]);
    assert!(links(&files, "unrelated").is_empty());
}

#[test]
fn dart_stage_two_generic_closure_keeps_provider_family_types() {
    let files = [(
        "main.dart",
        r#"
class Repo { void watchRecent(String id){} }
final repo = Provider<Repo>((ref)=>Repo());
final recent = StreamProvider.family<void, String>((ref, id) => ref.watch(repo).watchRecent(id));
"#,
    )];
    assert_eq!(links(&files, "recent"), ["callback Repo.watchRecent"]);
}

#[test]
fn dart_collections_propagate_elements_and_respect_shadowing() {
    let got = links(
        &[(
            "a.dart",
            r#"
class Item { void use() {} }
void main(List<Item> items, Map<String, Item> byId) {
  items[0].use();
  byId['k']?.use();
  items.where((v) => true).toList().first.use();
  items.forEach((v) { v.use(); });
  for (final v in byId.values) { v.use(); }
  final more = <Item>[];
  more.last.use();
  items.map<Item>((v) => v).single.use();
}
"#,
        )],
        "main",
    );
    assert_eq!(got, vec!["Item.use"; 7]);
    assert!(links(&[("a.dart", "class List<T> {} class Item { void use() {} } void main(List<Item> xs) { xs.first.use(); }")],"main").is_empty());
}

#[test]
fn dart_package_signatures_extensions_and_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = &base.join("app");
    let dep = base.join("dep space");
    for path in [
        root.join("lib"),
        root.join(".dart_tool"),
        dep.join("lib/src"),
    ] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(
        root.join("pubspec.yaml"),
        "name: app\ndev_dependencies:\n  helper: any\n",
    )
    .unwrap();
    fs::write(dep.join("pubspec.yaml"), "name: helper\n").unwrap();
    let config = root.join(".dart_tool/package_config.json");
    fs::write(&config, r#"{"configVersion":2,"packages":[{"name":"helper","rootUri":"../../dep%20space","packageUri":"lib/"}]}"#).unwrap();
    fs::write(
        dep.join("lib/test.dart"),
        "export 'src/api.dart' hide hidden;",
    )
    .unwrap();
    fs::write(
        dep.join("lib/view.dart"),
        "export 'src/api.dart' show Point;",
    )
    .unwrap();
    let api = dep.join("lib/src/api.dart");
    let initial = r#"
import 'package:app/types.dart' as a;
typedef Action<T> = void Function(T item);
void run(Action<a.Item> cb) {}
void another(Action<a.Other> cb) {}
void hidden(Action<a.Item> cb) {}
void apply<T>(void Function(T) cb) {}
class Point { Point.zero(); Point next() => this; void move() {} }
"#;
    fs::write(&api, initial).unwrap();
    fs::write(
        root.join("lib/types.dart"),
        "class Item { void use() {} } class Other { void use() {} }",
    )
    .unwrap();
    fs::write(root.join("lib/ext.dart"), "import 'package:helper/view.dart'; extension Pretty on Point { void draw() {} void move() {} }").unwrap();
    fs::write(
        root.join("lib/main.dart"),
        r#"
import 'package:helper/test.dart' as h;
import 'ext.dart';
class Mine { void use() {} }
void main(h.Point p) {
  h.run((x) { x.use(); });
  h.hidden((x) { x.use(); });
  h.apply<Mine>((x) { x.use(); });
  p.next().draw();
  h.Point.zero().draw();
  p.move();
}
"#,
    )
    .unwrap();
    // Force the incremental overlay path. The first file owns the shared
    // summary and does not import the dependency itself.
    for i in 0..128 {
        fs::write(
            root.join(format!("lib/aux{i}.dart")),
            format!("void aux{i}() {{}}"),
        )
        .unwrap();
    }
    let read = || {
        Index::refresh(root).unwrap();
        let idx = Index::require(root).unwrap();
        let g = idx.graph().unwrap();
        assert_eq!(g.files.len(), 131);
        g.definitions()
            .find(|(_, f)| f.label() == "main")
            .unwrap()
            .1
            .calls
            .iter()
            .filter_map(|c| c.to.map(|id| g.function(id).label()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        read(),
        ["Item.use", "Mine.use", "Pretty.draw", "Pretty.draw"]
    );
    let main = root.join("lib/main.dart");
    let source = fs::read_to_string(&main).unwrap();
    fs::write(&main, source.replace("h.run(", "h.another(")).unwrap();
    assert_eq!(
        read(),
        ["Other.use", "Mine.use", "Pretty.draw", "Pretty.draw"]
    );
    fs::write(&main, source).unwrap();
    assert_eq!(
        read(),
        ["Item.use", "Mine.use", "Pretty.draw", "Pretty.draw"]
    );
    fs::write(&api, initial.replace("a.Item", "a.Other")).unwrap();
    assert_eq!(
        read(),
        ["Other.use", "Mine.use", "Pretty.draw", "Pretty.draw"]
    );
    fs::write(dep.join("pubspec.yaml"), "name: unrelated\n").unwrap();
    assert!(read().is_empty());
    fs::write(dep.join("pubspec.yaml"), "name: helper\n").unwrap();
    let outside = base.join("outside.dart");
    fs::rename(&api, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &api).unwrap();
    assert!(read().is_empty());
    fs::remove_file(&api).unwrap();
    fs::rename(&outside, &api).unwrap();
    assert_eq!(
        read(),
        ["Other.use", "Mine.use", "Pretty.draw", "Pretty.draw"]
    );
    fs::write(config, "{}").unwrap();
    assert!(read().is_empty());
}

#[test]
fn dart_collection_callbacks_and_nullable_loop_values_keep_their_types() {
    let files = [(
        "main.dart",
        r#"
class Item { void use() {} }
void visit(Map<String, void Function(Item it)> actions) {}
void main(Set<Item>? input) {
  for (final item in input ?? const <Item>{}) { item.use(); }
  visit({'first': (it) { it.use(); }});
}
"#,
    )];
    assert_eq!(links(&files, "main"), ["Item.use", "visit", "Item.use"]);
}

#[test]
fn dart_defaults_and_mixin_fields_supply_the_receiver() {
    let files = [(
        "main.dart",
        r#"
class Item { void use() {} }
mixin HasItem { final item = Item(); }
class Box<T extends Item> with HasItem { T get value => throw UnimplementedError(); }
void main(Box box) { box.value.use(); box.item.use(); }
"#,
    )];
    assert_eq!(links(&files, "main"), ["Item.use", "Item.use"]);
}

#[test]
fn dart_promotions_are_scoped() {
    let files = [(
        "a.dart",
        r#"
class A { void go(){} }
class B { void go(){} }
void main(Object x) {
 (x as A).go();
 if(x is B){ x.go(); } else { (x as dynamic).go(); }
 switch(x){case A(): x.go(); case B b: b.go(); default: break;}
 if(x is! A) return;
 x.go();
}
"#,
    )];
    assert_eq!(
        links(&files, "main"),
        ["A.go", "B.go", "A.go", "B.go", "A.go"]
    );
    let shadow = [(
        "a.dart",
        r#"
class A { void go(){} }
void main(dynamic x, dynamic y) {
 if(x is A){ x=y; x.go(); }
 x.go();
 if(x is A || y is A){ x.go(); }
 switch(x){ case A(): break; default: x.go(); }
}
"#,
    )];
    assert!(links(&shadow, "main").is_empty());
}

#[test]
fn dart_external_generics_and_chains_refresh_after_dependency_edits() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = &base.join("app");
    let dep = base.join("tools");
    fs::create_dir_all(root.join(".dart_tool")).unwrap();
    fs::create_dir_all(dep.join("lib")).unwrap();
    fs::write(
        root.join("pubspec.yaml"),
        "name: app\ndependencies:\n  tools: any\n",
    )
    .unwrap();
    fs::write(
        root.join(".dart_tool/package_config.json"),
        r#"{"configVersion":2,"packages":[
            {"name":"tools","rootUri":"../../tools","packageUri":"lib/"}
        ]}"#,
    )
    .unwrap();
    fs::write(dep.join("pubspec.yaml"), "name: tools\n").unwrap();
    let api = dep.join("lib/tools.dart");
    let source = r#"
typedef Create<T> = T Function();
typedef Action<T> = void Function(T value);
void run<T>(Create<T> create, Action<T> body) {}
void visit<T>(T item, void Function(T) body) {}
void combine<T>(T one, T two, Action<T> body) {}
class Pointer { final Vector position; Pointer(this.position); }
class Vector { Vector operator /(double n) => this; }
void frame(Action<Pointer> body) {}
"#;
    fs::write(&api, source).unwrap();
    let app = root.join("main.dart");
    let code = r#"
import 'package:tools/tools.dart';
class Item { Item(); void save() {} }
extension Screen on Vector { void draw(){} }
void main(Item item, Pointer p) {
 run(Item.new,(v){v.save();});
 run(()=>Item(),(v){v.save();});
 visit(item,(v){v.save();});
 combine(item,p,(v){v.save();});
 frame((e){e.position.draw();});
 (p.position / 2.0).draw();
}
"#;
    fs::write(&app, code).unwrap();
    let read = || {
        Index::refresh(root).unwrap();
        let idx = Index::require(root).unwrap();
        let g = idx.graph().unwrap();
        let f = g.definitions().find(|(_, f)| f.name == "main").unwrap().1;
        f.calls
            .iter()
            .filter_map(|c| c.to.map(|id| g.function(id).label()))
            .filter(|n| n == "Item.save" || n == "Screen.draw")
            .collect::<Vec<_>>()
    };
    let expected = [
        "Item.save",
        "Item.save",
        "Item.save",
        "Screen.draw",
        "Screen.draw",
    ];
    assert_eq!(read(), expected);
    fs::write(&app, format!("{code}\n// edit\n")).unwrap();
    assert_eq!(read(), expected);
    // Change the dependency without changing its byte length or the application.
    fs::write(&api, source.replace("Vector position", "String position")).unwrap();
    assert_eq!(read(), ["Item.save"; 3]);
}

#[test]
fn dart_infers_applied_mixin_and_local_generic_callback_types() {
    let source = r#"
class Item { Item(); void save(){} }
mixin HasParent<T> { late T parent; }
class Holder with HasParent<Item> {}
class Derived extends Holder {}
void apply<T>(T Function() create, void Function(T value) body) {}
void main(Derived d) {
 d.parent.save();
 apply(Item.new, (item) { item.save(); });
}
"#;
    let calls = links(&[("main.dart", source)], "main");
    assert_eq!(
        calls.iter().filter(|s| *s == "Item.save").count(),
        2,
        "{calls:?}"
    );
}

#[test]
fn dart_switch_expression_and_guard_refine_only_the_matching_value() {
    let source = r#"
class A { int read() => 0; }
class B { int read() => 1; }
void main(Object x, Object y) {
 final value = switch(x) { A() => x.read(), B b => b.read(), _ => 0 };
 if (y is! A) {} else { y.read(); }
 x as B;
 x.read();
}
"#;
    assert_eq!(
        links(&[("main.dart", source)], "main"),
        ["A.read", "B.read", "A.read", "B.read"]
    );
}

#[test]
fn dart_numeric_extensions_use_both_operands_and_visible_constants() {
    let source = r#"
import 'dart:math' as math;
extension Real on double { void mark() {} }
extension Whole on int { void mark() {} }
void main(int n, double x, dynamic unknown) {
 (n + 1).mark();
 (n * x).mark();
 (n / 2).mark();
 (-math.pi).mark();
 double.infinity.mark();
 (n + unknown).mark();
}
"#;
    assert_eq!(
        links(&[("main.dart", source)], "main"),
        [
            "Whole.mark",
            "Real.mark",
            "Real.mark",
            "Real.mark",
            "Real.mark"
        ]
    );
    let shadow = source.replace("int n,", "int n, Object math,");
    assert_eq!(links(&[("main.dart", &shadow)], "main").len(), 4);
}

#[test]
fn dart_local_function_targets_follow_the_innermost_block() {
    let source = r#"
void main() {
 { void check() {} check(); }
 { void check() {} check();
   { void check() {} check(); }
   check();
 }
 check();
}
"#;
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    fs::write(root.join("main.dart"), source).unwrap();
    Index::refresh(&root).unwrap();
    let index = Index::require(&root).unwrap();
    let g = index.graph().unwrap();
    let f = g.definitions().find(|(_, f)| f.name == "main").unwrap().1;
    let lines: Vec<_> = f
        .calls
        .iter()
        .map(|c| c.to.map(|id| g.function(id).line))
        .collect();
    assert_eq!(lines, [Some(3), Some(4), Some(5), Some(4), None]);
}

#[test]
fn dart_type_bounds_and_instantiated_ancestors_supply_signatures() {
    let source = r#"
class Item { void use() {} }
class Holder<T> { late T item; T getItem() => item; }
class Middle<X> extends Holder<X> {}
class Leaf extends Middle<Item> {}
class Client<T extends Item, H extends Holder<T>> {
  late H holder;
  void run(T value) { value.use(); holder.item.use(); }
}
void apply<U extends Item>(U item) { item.use(); }
void main(Leaf leaf) { leaf.item.use(); leaf.getItem().use(); }
"#;
    let files = [("main.dart", source)];
    assert_eq!(links(&files, "Client.run"), ["Item.use", "Item.use"]);
    assert_eq!(links(&files, "apply"), ["Item.use"]);
    assert_eq!(
        links(&files, "main"),
        ["Item.use", "Item.use", "Holder.getItem"]
    );
}

#[test]
fn dart_external_fields_follow_intermediate_types_across_exports() {
    let d = tempfile::tempdir().unwrap();
    let base = d.path().canonicalize().unwrap();
    let root = base.join("app");
    let dep = base.join("gesture");
    fs::create_dir_all(root.join(".dart_tool")).unwrap();
    fs::create_dir_all(dep.join("lib")).unwrap();
    fs::write(
        root.join("pubspec.yaml"),
        "name: app\ndependencies:\n  gesture: any\n",
    )
    .unwrap();
    fs::write(
        root.join(".dart_tool/package_config.json"),
        r#"{"configVersion":2,"packages":[
      {"name":"gesture","rootUri":"../../gesture","packageUri":"lib/"}
    ]}"#,
    )
    .unwrap();
    fs::write(dep.join("pubspec.yaml"), "name: gesture\n").unwrap();
    fs::write(
        dep.join("lib/api.dart"),
        "export 'event.dart';\nexport 'velocity.dart';\nexport 'offset.dart';",
    )
    .unwrap();
    fs::write(
        dep.join("lib/event.dart"),
        "import 'velocity.dart';\nclass Base { late Velocity velocity; }\nclass Event extends Base {}",
    )
    .unwrap();
    let path = dep.join("lib/velocity.dart");
    fs::write(
        &path,
        "import 'offset.dart';\nclass Velocity { Offset get pixels => Offset(); }",
    )
    .unwrap();
    fs::write(dep.join("lib/offset.dart"), "class Offset {}").unwrap();
    fs::write(
        root.join("main.dart"),
        r#"
import 'package:gesture/api.dart';
extension Screen on Offset { void draw() {} }
void main(Event event) { event.velocity.pixels.draw(); }
"#,
    )
    .unwrap();
    let read = || {
        Index::refresh(&root).unwrap();
        let idx = Index::require(&root).unwrap();
        let g = idx.graph().unwrap();
        let f = g.definitions().find(|(_, f)| f.name == "main").unwrap().1;
        f.calls
            .iter()
            .filter_map(|c| c.to.map(|id| g.function(id).label()))
            .collect::<Vec<_>>()
    };
    assert_eq!(read(), ["Screen.draw"]);
    // Changing only the intermediate field must invalidate the package summary.
    fs::write(path, "class Velocity { String get pixels => ''; }").unwrap();
    assert!(read().is_empty());
}

#[test]
fn dart_inherited_callbacks_bind_the_declaring_class_parameter() {
    let files = [(
        "main.dart",
        r#"
class Entry { void show() {} }
typedef Action<T> = void Function(T item);
class Base<T> { void visit(Action<T> action) {} }
class Page extends Base<Entry> {}
void main(Page p) { p.visit((e) { e.show(); }); }
"#,
    )];
    assert_eq!(links(&files, "main"), ["Base.visit", "Entry.show"]);
}

#[test]
fn dart_math_functions_require_visible_imports() {
    let text = r#"
import 'dart:math' as m show atan2, pi;
extension Angle on double { void display() {} }
void main() {
 (m.atan2(1, 1) + m.pi).display();
 m.sin(0).display();
}
"#;
    assert_eq!(links(&[("main.dart", text)], "main"), ["Angle.display"]);
}

#[test]
fn dart_record_extensions_keep_their_library() {
    let files = [
        (
            "range.dart",
            "typedef Range = (double, double); extension Sample on Range { void pick() {} }",
        ),
        (
            "model.dart",
            "import 'range.dart'; class Settings { late Range range; }",
        ),
        (
            "app.dart",
            "import 'range.dart'; import 'model.dart'; void main(Settings s) { s.range.pick(); }",
        ),
    ];
    assert_eq!(links(&files, "main"), ["Sample.pick"]);
}

#[test]
fn dart_named_closures_use_the_exact_parameter_and_callable() {
    let files = [
        (
            "lib.dart",
            r#"
class A { void run() {} }
class B { void run() {} }
typedef Visit<T> = void Function(T value);
void walk({required Visit<A> first, required Visit<B> second}) {}
class Screen({required final void Function(A)? _ready});
class Page<T> { void visit({required Visit<T> ready}) {} }
"#,
        ),
        (
            "app.dart",
            r#"
import 'lib.dart';
void main(Page<B> page) {
 walk(second:(b) {b.run();}, first:(a){a.run();});
 Screen(ready:(a){a.run();});
 page.visit(ready:(b){b.run();});
 unknown(ready:(x){x.run();});
}
"#,
        ),
    ];
    let targets = links(&files, "main");
    assert_eq!(
        targets
            .iter()
            .filter(|s| s.ends_with(".run"))
            .collect::<Vec<_>>(),
        ["B.run", "A.run", "A.run", "B.run"],
        "{targets:?}"
    );
}

#[test]
fn dart_collection_projections_keep_elements_across_generic_bases() {
    let files = [(
        "main.dart",
        r#"
class Item { void save() {} }
abstract class Batch<T> extends Iterable<T> {}
abstract class Items extends Batch<Item> {}
void main(Items batch, List<Item> list, Map<int,Item> map) {
 for(final item in batch) {item.save();}
 batch.where((item)=>true).take(2).first.save();
 list.removeLast().save();
 map.entries.map((e)=>e.value).toList().first.save();
 map.entries.forEach((e){e.value.save();});
 list.reversed.first.save();
}
"#,
    )];
    assert_eq!(links(&files, "main"), ["Item.save"; 6]);
}

#[test]
fn dart_external_bases_bind_members_and_named_callbacks_across_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("app");
    let lib = root.parent().unwrap().join("support");
    fs::create_dir_all(lib.join("lib")).unwrap();
    fs::create_dir_all(root.join(".dart_tool")).unwrap();
    fs::write(
        root.join("pubspec.yaml"),
        "name: app\ndependencies:\n  support: any\n",
    )
    .unwrap();
    fs::write(
        root.join(".dart_tool/package_config.json"),
        r#"{"configVersion":2,"packages":[
      {"name":"support","rootUri":"../../support","packageUri":"lib/"}
    ]}"#,
    )
    .unwrap();
    fs::write(lib.join("pubspec.yaml"), "name: support\n").unwrap();
    fs::write(
        lib.join("lib/api.dart"),
        "export 'page.dart';\nexport 'base.dart';",
    )
    .unwrap();
    fs::write(
        lib.join("lib/page.dart"),
        "import 'base.dart';\nexport 'api.dart';\nclass Page<T> extends Base<T> {}",
    )
    .unwrap();
    let base = lib.join("lib/base.dart");
    let content = r#"
typedef Verify<T> = void Function(T item);
class Base<T> {
 late T widget;
 T current() => widget;
 void test({required Verify<T> verify}) {}
}
"#;
    fs::write(&base, content).unwrap();
    fs::write(
        root.join("main.dart"),
        r#"
import 'package:support/api.dart' as sdk;
class Item { void use() {} }
class State extends sdk.Page<Item> {
 void render() { widget.use(); current().use(); }
}
void main(sdk.Page<Item> p) {
 p.test(verify:(v){v.use();});
 p.current().use();
 p.widget.use();
}
"#,
    )
    .unwrap();
    let read = || {
        Index::refresh(&root).unwrap();
        let index = Index::require(&root).unwrap();
        let graph = index.graph().unwrap();
        graph
            .definitions()
            .flat_map(|(_, f)| &f.calls)
            .filter_map(|c| c.to)
            .filter(|id| graph.function(*id).label() == "Item.use")
            .count()
    };
    assert_eq!(read(), 5);
    fs::write(
        base,
        content.replace("Verify<T> verify", "Verify<String> verify"),
    )
    .unwrap();
    assert_eq!(read(), 4);
}

#[test]
fn dart_iterator_current_tracks_the_iterable_element() {
    let files = [(
        "main.dart",
        r#"
class Item { void save() {} }
class Other { void save() {} }
void main(List<Item> list, Iterator<Other> items) {
 final cursor = list.iterator;
 if (cursor.moveNext()) cursor.current.save();
 if (items.moveNext()) items.current.save();
}
"#,
    )];
    assert_eq!(links(&files, "main"), ["Item.save", "Other.save"]);
}

#[test]
fn review_regression_route_uses_the_screen_after_an_import_prefix() {
    inspect(
        r#"
import 'package:go_router/go_router.dart';
import 'screens.dart' as screens;
final route = GoRoute(path: '/home', builder: (_, _) => const screens.Home());
"#,
        |g| {
            let routes = g
                .files
                .iter()
                .flat_map(|m| &m.relations)
                .filter(|r| r.kind == "route")
                .map(|r| (r.symbol.as_str(), r.detail.as_str()))
                .collect::<Vec<_>>();
            assert_eq!(routes, [("Home", "/home")]);
        },
    );
}

fn external_point_package(declaration: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("app");
    fs::create_dir_all(root.join(".dart_tool")).unwrap();
    fs::create_dir_all(base.join("helper/lib")).unwrap();
    fs::write(
        root.join("pubspec.yaml"),
        "name: app\ndependencies:\n  helper: any\n",
    )
    .unwrap();
    fs::write(root.join(".dart_tool/package_config.json"),
        r#"{"configVersion":2,"packages":[{"name":"helper","rootUri":"../../helper","packageUri":"lib/"}]}"#).unwrap();
    fs::write(base.join("helper/pubspec.yaml"), "name: helper\n").unwrap();
    fs::write(base.join("helper/lib/api.dart"), declaration).unwrap();
    fs::write(root.join("main.dart"),
        "import 'package:helper/api.dart'; extension Pretty on Point {void draw(){}} void main(Point p){p.next().draw();}").unwrap();
    (dir, root)
}

fn resolves_draw(index: &Index) -> bool {
    let graph = index.graph().unwrap();
    graph.definitions().any(|(_, f)| {
        f.name == "main"
            && f.calls.iter().any(|c| {
                c.to.is_some_and(|id| graph.function(id).label() == "Pretty.draw")
            })
    })
}

#[test]
fn review_regression_isolated_index_does_not_resolve_external_packages() {
    let (_dir, root) = external_point_package("class Point { Point next() => this; }");
    Index::refresh(&root).unwrap();
    assert!(resolves_draw(&Index::require(&root).unwrap()));
    assert!(!resolves_draw(&Index::isolated(&root).unwrap()));
}

#[test]
fn review_regression_comments_preserve_dart_type_promotions() {
    let src = r#"
class A { void go(){} }
class B { void go(){} }
void main(Object x, Object y) {
 if (x is! A) return;
 // Keep the promoted type.
 /* another comment */
 x.go();
 y as B;
 // Cast confirmed.
 y.go();
}
"#;
    assert_eq!(links(&[("a.dart", src)], "main"), ["A.go", "B.go"]);
}

#[test]
fn review_regression_math_constants_do_not_hide_static_fields() {
    let src = "class A {void run(){}} class B {static final A e = A();} void main(){ B.e.run(); }";
    assert_eq!(links(&[("a.dart", src)], "main"), ["A.run"]);
}

#[test]
fn review_regression_immediate_initializer_closures_keep_direct_edges() {
    let src =
        "int load()=>1; final value = (() => load())(); final later = () => (() => load())();";
    let files = [("a.dart", src)];
    assert_eq!(links(&files, "value"), ["load"]);
    assert_eq!(links(&files, "later"), ["callback load"]);
}

#[test]
fn review_regression_local_router_is_not_a_go_router_import() {
    for directive in ["export", "import"] {
        inspect(
            &format!(
                r#"
{directive} 'package:go_router/go_router.dart';
class GoRoute {{ GoRoute({{required String path, required Object builder}}); }}
class Home {{}}
final page=GoRoute(path:'/',builder:(_,_)=>Home());
"#
            ),
            |g| {
                assert!(
                    !g.files
                        .iter()
                        .flat_map(|m| &m.relations)
                        .any(|r| r.kind == "route"),
                    "{directive}"
                )
            },
        );
    }
}
#[test]
fn review_regression_external_types_accept_whitespace() {
    for separator in ["  ", "\t", "\n"] {
        let (_dir, root) = external_point_package(&format!(
            "class{separator}Point\n {{ Point next() => this; }}"
        ));
        Index::refresh(&root).unwrap();
        assert!(resolves_draw(&Index::require(&root).unwrap()));
    }
}

#[test]
fn dart_package_snapshot_rechecks_nested_entries_and_replacements() {
    let (_dir, root) = external_point_package("export 'nested/point.dart';");
    let lib = root.parent().unwrap().join("helper/lib");
    let nested = lib.join("nested");
    fs::create_dir(&nested).unwrap();
    // Exercise the parallel validation path with a real package tree.
    for id in 0..1024 {
        fs::write(lib.join(format!("unit_{id}.dart")), "").unwrap();
    }
    let file = nested.join("point.dart");
    let valid = "class Point { Point next() => this; }";
    let check = |expected| {
        Index::refresh(&root).unwrap();
        assert_eq!(resolves_draw(&Index::current(&root).unwrap()), expected);
    };
    check(false);
    fs::write(&file, valid).unwrap();
    check(true);
    fs::write(&file, "class Point { Point prev() => this; }").unwrap();
    check(false);
    fs::write(lib.join("temp"), valid).unwrap();
    fs::rename(lib.join("temp"), &file).unwrap();
    check(true);
    fs::remove_file(&file).unwrap();
    check(false);
    fs::write(&file, valid).unwrap();
    check(true);
    fs::rename(&nested, lib.join("other")).unwrap();
    std::os::unix::fs::symlink("other", &nested).unwrap();
    check(false);
}
