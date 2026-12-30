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
