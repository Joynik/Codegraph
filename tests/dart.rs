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
