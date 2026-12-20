//! End-to-end checks for static resolution. Fixtures have no language server.
use codegraph::Index;
use std::{fs, path::Path};

fn put(root: &Path, path: &str, text: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}
fn package() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    put(
        d.path(),
        "Cargo.toml",
        "[package]\nname='demo-app'\nversion='0.1.0'\n",
    );
    d
}
fn targets(root: &Path, entry: &str) -> Vec<String> {
    let root = root.canonicalize().unwrap();
    Index::refresh(&root).unwrap();
    let index = Index::current(&root).unwrap();
    let graph = index.graph().unwrap();
    let (_, f) = graph.definitions().find(|(_, f)| f.name == entry).unwrap();
    f.calls
        .iter()
        .filter_map(|c| c.to)
        .map(|id| {
            format!(
                "{}:{}",
                graph.files[id.0].path.display(),
                graph.function(id).name
            )
        })
        .collect()
}

#[test]
fn application_library_and_test_have_separate_roots() {
    let d = package();
    let r = d.path();
    put(r, "src/lib.rs", "pub fn identify(){} mod a;");
    put(r, "src/main.rs", "fn identify(){} mod b;");
    put(r, "src/a.rs", "fn from_lib(){crate::identify();}");
    put(
        r,
        "src/b.rs",
        "fn from_bin(){super::identify();demo_app::identify();}",
    );
    put(
        r,
        "tests/local.rs",
        "fn identify(){} fn from_test(){crate::identify(); demo_app::identify();}",
    );
    assert_eq!(targets(r, "from_lib"), ["src/lib.rs:identify"]);
    assert_eq!(
        targets(r, "from_bin"),
        ["src/main.rs:identify", "src/lib.rs:identify"]
    );
    assert_eq!(
        targets(r, "from_test"),
        ["tests/local.rs:identify", "src/lib.rs:identify"]
    );
}

#[test]
fn renamed_library_custom_binary_and_stacked_reexports() {
    let d = package();
    let r = d.path();
    let manifest = "[package]\nname='demo-app'\nversion='0.1.0'\n[lib]\nname='engine'\npath='core/root.rs'\n[[bin]]\nname='cli'\npath='tools/run.rs'\n";
    put(r, "Cargo.toml", manifest);
    put(
        r,
        "core/root.rs",
        "mod model; mod api; pub use api::create as load;",
    );
    put(
        r,
        "core/api/mod.rs",
        "pub use crate::model::make as create;",
    );
    put(r, "core/model.rs", "pub fn make(){}");
    put(
        r,
        "tools/run.rs",
        "use engine::load as fetch; fn entry(){fetch(); demo_app::load();}",
    );
    assert_eq!(targets(r, "entry"), ["core/model.rs:make"]);
    put(r, "Cargo.toml", &manifest.replace("engine", "other_engine"));
    assert!(targets(r, "entry").is_empty());
}

#[test]
fn two_globs_filter_collisions_and_preserve_explicit_bindings() {
    let d = package();
    let r = d.path();
    put(r, "src/lib.rs", "mod a; mod b; mod client;");
    put(r, "src/a.rs", "pub fn work(){} pub fn left(){}");
    put(r, "src/b.rs", "pub fn work(){} pub fn right(){}");
    put(
        r,
        "src/client.rs",
        "use crate::a::*;use crate::b::*;fn entry(){left();right();work();}",
    );
    assert_eq!(targets(r, "entry"), ["src/a.rs:left", "src/b.rs:right"]);
    put(
        r,
        "src/client.rs",
        "use crate::a::*;use crate::b::*;use crate::b::work;fn entry(){work();}",
    );
    assert_eq!(targets(r, "entry"), ["src/b.rs:work"]);
}

#[test]
fn modules_and_functions_can_share_names() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod task; pub use task::task;fn entry(){task();task::run();}",
    );
    put(r, "src/task.rs", "pub fn task(){} pub fn run(){}");
    assert_eq!(targets(r, "entry"), ["src/task.rs:task", "src/task.rs:run"]);
}

#[test]
fn cross_target_iterator_and_distributed_impl_relink_after_signature_edit() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod model; mod ops;pub use model::{List,Item};",
    );
    put(
        r,
        "src/model.rs",
        "pub struct List;pub struct Item;pub struct Other; impl Other {pub fn show(&self){}}",
    );
    let ops = "use super::model::*;impl List{pub fn entries(&self)->impl Iterator<Item=(usize,Item)>{todo!()}} impl Item{pub fn show(&self){}}";
    put(r, "src/ops.rs", ops);
    put(
        r,
        "src/main.rs",
        "use demo_app::List;fn entry(l:&List){for (_,item) in l.entries(){item.show();} l.entries().filter(|(_,item)|{item.show();true});}",
    );
    let mut t = targets(r, "entry");
    t.sort();
    assert_eq!(
        t,
        [
            "src/ops.rs:entries",
            "src/ops.rs:entries",
            "src/ops.rs:show",
            "src/ops.rs:show"
        ]
    );
    put(r, "src/ops.rs", &ops.replace("usize,Item", "usize,Other"));
    assert_eq!(
        targets(r, "entry")
            .iter()
            .filter(|x| x.as_str() == "src/model.rs:show")
            .count(),
        2
    );
}

#[test]
fn nested_functions_and_callback_parameters_preserve_scope() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        r#"
struct Item;
impl Item {
    fn run(&self){}
    fn visit(&self, mut callback:impl FnMut(&Self,usize)){callback(self,0)}
}
fn entry(i:Item){
    fn nested(x:&Item){x.run()}
    i.visit(|value,_|value.run());
    nested(&i);
}
fn outside(i:Item){nested(&i);}
"#,
    );
    let t = targets(r, "entry");
    assert!(t.iter().any(|s| s.ends_with(":run")));
    assert!(t.iter().any(|s| s.ends_with(":nested")));
    assert!(targets(r, "outside").is_empty());
}

#[test]
fn cyclic_public_aliases_do_not_select_unrelated_names() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod a;mod b;fn run(){} fn entry(){a::run();}",
    );
    put(r, "src/a.rs", "pub use crate::b::run;");
    put(r, "src/b.rs", "pub use crate::a::run;");
    assert!(targets(r, "entry").is_empty());
}

#[test]
fn path_attribute_overrides_conventional_sibling() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        r#"#[path = "platform/backend.rs"] mod backend;fn entry(){backend::run();}"#,
    );
    put(r, "src/platform/backend.rs", "pub fn run(){}");
    put(r, "src/backend.rs", "pub fn run(){}");
    assert_eq!(targets(r, "entry"), ["src/platform/backend.rs:run"]);
}

#[test]
fn tuple_fields_and_nested_enum_bindings_use_declaration_types() {
    let d = package();
    let r = d.path();
    put(r, "src/lib.rs", "mod data; pub use data::{Event,Wrapper};");
    put(
        r,
        "src/data.rs",
        "pub struct Item; impl Item{pub fn show(&self){}} pub struct Wrapper(pub Item);pub enum Event{Ready(usize,Wrapper)}",
    );
    put(
        r,
        "src/main.rs",
        "use demo_app::Event;fn entry(e:Event){match e{Event::Ready(_,w)=>w.0.show()}}",
    );
    assert_eq!(targets(r, "entry"), ["src/data.rs:show"]);
}

#[test]
fn map_values_follow_inserts_but_not_shadowed_names() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        r#"use std::collections::HashMap;
    struct Item;impl Item{fn show(&self){}}
    fn entry(item:Item){
        let mut map=HashMap::new();
        map.insert(1,item);
        map.get(&1).unwrap().show();
        {let map=unknown();map.get(&1).unwrap().show();}
    }"#,
    );
    assert_eq!(targets(r, "entry"), ["src/lib.rs:show"]);
}

#[test]
fn entry_closures_and_tuple_iterators_use_the_right_value() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        r#"
use std::collections::HashMap;
struct Item;
impl Item{fn show(&self){}}
fn entry(rows:Vec<Item>,other:Vec<usize>){
    let mut data=HashMap::new();
    data.entry(1).or_insert_with(||Some(Item));
    if let Some(Some(value))=data.get(&1){value.show();}
    for (_,value) in other.iter().zip(rows.iter()){value.show();}
}"#,
    );
    assert_eq!(targets(r, "entry"), ["src/lib.rs:show", "src/lib.rs:show"]);
}

#[test]
fn follows_a_deref_target_to_a_field_method() {
    let d = package();
    put(
        d.path(),
        "src/lib.rs",
        r#"
struct Item;
impl Item { fn check(&self) {} }
struct Record { item: Item }
struct Wrapper(Record);
impl std::ops::Deref for Wrapper {
    type Target = Record;
    fn deref(&self) -> &Self::Target { &self.0 }
}
fn inspect(value: &Wrapper) { value.item.check(); }
"#,
    );
    assert_eq!(targets(d.path(), "inspect"), ["src/lib.rs:check"]);
}

#[test]
fn review_relative_attribute_paths() {
    let d = package();
    let p = d.path();
    put(p, "src/helper.rs", "pub fn save(){}");
    put(
        p,
        "tests/it.rs",
        r#"#[path="../src/helper.rs"] mod helper; fn run(){helper::save();}"#,
    );
    assert_eq!(targets(p, "run"), ["src/helper.rs:save"]);
}

#[test]
fn shared_module_has_no_unique_crate_root() {
    let d = package();
    for name in ["a", "b", "c"] {
        put(
            d.path(),
            &format!("src/bin/{name}.rs"),
            r#"#[path="../shared.rs"] mod shared; fn run(){}"#,
        );
    }
    put(d.path(), "src/shared.rs", "fn shared_call(){crate::run();}");
    assert!(targets(d.path(), "shared_call").is_empty());
}

#[test]
fn generic_result_alias_through_reexport() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod error; mod api; pub use error::Result;",
    );
    put(
        r,
        "src/error.rs",
        "pub type Result<T> = std::result::Result<T,()>;",
    );
    put(
        r,
        "src/api.rs",
        r#"
use crate::Result;
struct Item;
impl Item { fn make()->Result<Self>{Ok(Self)} fn work(&self){} }
fn entry()->Result<()> {Item::make()?.work(); Ok(())}
"#,
    );
    assert!(targets(r, "entry").contains(&"src/api.rs:work".into()));
}

#[test]
fn shared_test_helper_can_use_local_library_import() {
    let d = package();
    let r = d.path();
    put(r, "src/lib.rs", "pub fn open(){}");
    for path in ["tests/a.rs", "tests/b.rs"] {
        put(r, path, "mod common;");
    }
    put(
        r,
        "tests/common/mod.rs",
        "pub fn entry(){use demo_app::open; open();}",
    );
    assert_eq!(targets(r, "entry"), ["src/lib.rs:open"]);
}

#[test]
fn cargo_default_features_break_only_known_ties() {
    let d = package();
    let r = d.path().canonicalize().unwrap();
    put(
        &r,
        "src/lib.rs",
        r#"#[cfg(feature="fast")]
fn select(){}
#[cfg(not(any(feature="fast",feature="extra")))]
fn select(){}
#[cfg(custom)] fn other(){}
#[cfg(not(custom))] fn other(){}
fn entry(){select();other();}"#,
    );
    for (features, line) in [("['bundle']", 2), ("[]", 4)] {
        put(
            &r,
            "Cargo.toml",
            &format!(
                "[package]\nname='demo'\nversion='0.1.0'\n[features]\ndefault={features}\nbundle=['fast']\nfast=[]\nextra=[]\n"
            ),
        );
        assert_eq!(targets(&r, "entry"), ["src/lib.rs:select"]);
        let index = Index::current(&r).unwrap();
        let graph = index.graph().unwrap();
        let (_, entry) = graph
            .definitions()
            .find(|(_, f)| f.name == "entry")
            .unwrap();
        assert_eq!(graph.function(entry.calls[0].to.unwrap()).line, line);
    }
}

#[test]
fn inherited_workspace_dependency_resolves_reexports_and_generic_chains() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    put(
        r,
        "Cargo.toml",
        "[workspace]\nmembers=['api','app']\n[workspace.dependencies]\nrenamed={package='core-api',path='api'}",
    );
    put(
        r,
        "api/Cargo.toml",
        "[package]\nname='core-api'\nversion='0.1.0'",
    );
    put(
        r,
        "api/src/lib.rs",
        "mod inner; pub use inner::Item as Record; pub fn make()->Record { Record }",
    );
    put(
        r,
        "api/src/inner.rs",
        "pub struct Item; impl Item {pub fn touch(&self){}}",
    );
    put(
        r,
        "app/Cargo.toml",
        "[package]\nname='app'\nversion='0.1.0'\n[dependencies]\nrenamed.workspace=true",
    );
    put(
        r,
        "app/src/main.rs",
        "use renamed::make; fn run(){make().touch()}",
    );
    assert_eq!(targets(r, "run").len(), 2);
    put(
        r,
        "app/Cargo.toml",
        "[package]\nname='app'\nversion='0.1.0'",
    );
    assert!(targets(r, "run").is_empty());
}

#[test]
fn inline_modules_separate_equal_names_and_follow_nested_imports() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod a { pub fn ready(){} } mod b {pub fn ready(){}} mod c;",
    );
    put(
        r,
        "src/c.rs",
        "use crate::a::ready; fn check(){ready();crate::b::ready();}",
    );
    assert_eq!(targets(r, "check").len(), 2);
    let root = r.canonicalize().unwrap();
    let idx = Index::current(&root).unwrap();
    let f = idx
        .graph()
        .unwrap()
        .definitions()
        .find(|(_, f)| f.name == "check")
        .unwrap()
        .1;
    assert_ne!(f.calls[0].to, f.calls[1].to);
}

#[test]
fn local_type_imports_resolve_in_their_own_module() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod data {pub struct Handle;impl Handle {pub fn make()->Self {Self} pub fn read(&self){}}} mod tests {use crate::data::Handle as H; fn inside(){H::make().read();}} fn outside(){H::make();Handle::make();}",
    );
    assert_eq!(targets(r, "inside").len(), 2);
    assert!(targets(r, "outside").is_empty());
}

#[test]
fn imported_extension_method_on_primitive_needs_visible_trait() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod ext {pub trait Count{fn tally(&self);} impl Count for str{fn tally(&self){}}} mod with;mod without;",
    );
    put(
        r,
        "src/with.rs",
        r#"use crate::ext::Count;fn allowed(){"ok".tally();}"#,
    );
    put(r, "src/without.rs", r#"fn denied(){"ok".tally();}"#);
    assert_eq!(targets(r, "allowed").len(), 1);
    assert!(targets(r, "denied").is_empty());
}

#[test]
fn nested_functions_do_not_escape_their_module() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod a {fn hidden(){} fn inside(){hidden();}} fn outside(){hidden();}",
    );
    assert_eq!(targets(r, "inside").len(), 1);
    assert!(targets(r, "outside").is_empty());
}

#[test]
fn nested_test_inherits_parent_types_and_field_origins() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod inner {struct Data;impl Data {fn read(&self){}} struct Boxed{data:Data} impl Boxed {fn make()->Self {todo!()}} mod tests {use super::*; fn test_nested(){Boxed::make().data.read();}}}",
    );
    assert_eq!(targets(r, "test_nested").len(), 2);
}

#[test]
fn automatic_bench_can_use_development_dependencies() {
    let d = package();
    let r = d.path();
    put(
        r,
        "Cargo.toml",
        "[package]\nname='app'\nversion='0.1.0'\n[dev-dependencies]\nhelper={path='helper'}",
    );
    put(
        r,
        "helper/Cargo.toml",
        "[package]\nname='helper'\nversion='0.1.0'",
    );
    put(r, "helper/src/lib.rs", "pub fn prepare(){}");
    put(r, "src/lib.rs", "fn ordinary(){helper::prepare();}");
    put(r, "benches/sample.rs", "fn bench(){helper::prepare();}");
    assert_eq!(targets(r, "bench").len(), 1);
    assert!(targets(r, "ordinary").is_empty());
}

#[test]
fn nearest_inline_function_shadows_glob_and_parent() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "fn item()->u8{1} mod tests {use super::*;fn item()->u8{2} fn inside(){item();}} fn outside(){item();}",
    );
    assert_eq!(targets(r, "inside").len(), 1);
    let idx = Index::current(&r.canonicalize().unwrap()).unwrap();
    let g = idx.graph().unwrap();
    let target = |n: &str| {
        g.definitions().find(|(_, f)| f.name == n).unwrap().1.calls[0]
            .to
            .unwrap()
    };
    assert_ne!(target("inside"), target("outside"));
}

#[test]
fn dependency_module_aliases_do_not_require_a_local_module() {
    let d = package();
    let r = d.path();
    put(
        r,
        "Cargo.toml",
        "[package]\nname='app'\nversion='0.1.0'\n[dependencies]\napi={path='api'}",
    );
    put(
        r,
        "api/Cargo.toml",
        "[package]\nname='api'\nversion='0.1.0'",
    );
    put(
        r,
        "api/src/lib.rs",
        "pub struct Item;impl Item {pub fn use_it(&self){}} pub fn make()->Item{Item}",
    );
    put(
        r,
        "src/lib.rs",
        "use api::{self as ext,Item};fn entry(i:ext::Item){ext::make().use_it();i.use_it()}",
    );
    assert_eq!(targets(r, "entry").len(), 3);
    put(
        r,
        "src/lib.rs",
        "use self::api as ext;fn entry(i:ext::Item){ext::make().use_it();i.use_it()}",
    );
    assert!(targets(r, "entry").is_empty());
}

#[test]
fn nested_trait_import_and_reexport_bind_to_their_declaration() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod model;mod prelude{pub use crate::model::Has as Read;} mod inner {use crate::prelude::Read;struct Data;impl Read for Data{} fn check(a:Data){a.read();}}",
    );
    put(r, "src/model.rs", "pub trait Has{fn read(&self){}}");
    assert_eq!(targets(r, "check").len(), 1);
}

#[test]
fn crate_alias_and_generic_qualified_trait_calls() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod consumer;pub struct Data; impl Data{pub fn read(&self){}} pub trait Print<T>{fn show(&self,t:T){}}",
    );
    put(
        r,
        "src/consumer.rs",
        "use crate as api;use crate::Print; fn check(d:api::Data,p:&impl Print<usize>){d.read();Print::<usize>::show(p,2);}",
    );
    assert_eq!(targets(r, "check").len(), 2);
}

#[test]
fn primitive_extensions_are_separate_for_char_and_str() {
    let d = package();
    let r = d.path();
    put(
        r,
        "src/lib.rs",
        "mod ext {pub trait Count{fn tally(&self);} impl Count for str{fn tally(&self){}}impl Count for char{fn tally(&self){}}}mod with;mod without;",
    );
    put(
        r,
        "src/with.rs",
        r#"use crate::ext::Count; fn allowed(){'x'.tally();"s".tally();}"#,
    );
    put(r, "src/without.rs", "fn denied(){'x'.tally();}");
    assert_eq!(targets(r, "allowed").len(), 2);
    assert!(targets(r, "denied").is_empty());
}

#[test]
fn shared_modules_keep_common_external_declarations() {
    let d = package();
    let r = d.path();
    put(
        r,
        "Cargo.toml",
        "[package]\nname='app'\nversion='0.1.0'\n[dependencies]\nmodel={path='model'}",
    );
    put(
        r,
        "model/Cargo.toml",
        "[package]\nname='model'\nversion='0.1.0'",
    );
    put(
        r,
        "model/src/lib.rs",
        "pub struct Data;impl Data{pub fn check(&self){}}",
    );
    put(r, "src/lib.rs", "mod common;");
    put(r, "src/main.rs", "mod common;fn main(){}");
    put(
        r,
        "src/common.rs",
        "use model::Data;fn entry(x:Data){x.check();}",
    );
    assert_eq!(targets(r, "entry"), ["model/src/lib.rs:check"]);
}
