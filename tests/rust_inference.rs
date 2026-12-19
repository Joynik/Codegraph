use codegraph::Index;
use std::{fs, path::Path};

fn links(root: &Path, entry: &str, method: &str) -> Vec<String> {
    let root = root.canonicalize().unwrap();
    Index::refresh(&root).unwrap();
    let index = Index::current(&root).unwrap();
    let g = index.graph().unwrap();
    let (_, f) = g.definitions().find(|(_, f)| f.name == entry).unwrap();
    f.calls
        .iter()
        .filter(|c| c.name == method)
        .map(|c| {
            c.to.map(|id| g.function(id).owner.clone())
                .unwrap_or_default()
        })
        .collect()
}
fn fixture(source: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("src")).unwrap();
    fs::write(d.path().join("src/lib.rs"),format!("struct One; impl One {{ fn run(&self){{}} }} struct Two; impl Two {{fn run(&self){{}}}}\n{source}")).unwrap();
    d
}

#[test]
fn returns_tuple_self_and_error_transforms() {
    let d = fixture(
        r#"
impl One { fn open()->Result<Self,()> {Ok(Self)} }
fn pair()->(usize,Two,One){(1,Two,One)}
fn entry()->Result<(),()>{
    let (_, b, mut a)=pair();
    a.run(); b.run();
    One::open().map_err(|_|())?.run();
    let v=One::open().expect("valid"); v.run();
    Some(b).unwrap().run();
    Ok(())
}"#,
    );
    assert_eq!(
        links(d.path(), "entry", "run"),
        ["One", "Two", "One", "One", "Two"]
    );
}
#[test]
fn wrappers_fields_and_chains() {
    let d = fixture(
        r#"
use std::sync::{Arc,RwLock,Mutex};
struct Outer { item:Box<One> }
impl Outer {fn get(&self)->&One {&self.item}}
fn entry(a:Arc<Mutex<Outer>>, b:RwLock<Two>)->Result<(),()>{
    let guard=a.lock().map_err(|_|())?;
    guard.item.run();
    guard.get().run();
    b.read().unwrap().run();
    b.write().unwrap().run();
    Box::new(One{}).run();
    Ok(())
}"#,
    );
    assert_eq!(
        links(d.path(), "entry", "run"),
        ["One", "One", "Two", "Two", "One"]
    );
}
#[test]
fn generic_return_arguments_fields_and_method_chains() {
    let d = fixture(
        r#"
struct Holder<T> { value:T }
impl<T> Holder<T> {fn new(value:T)->Self{Self{value}} fn borrow(&self)->&T{&self.value}}
fn identity<T>(x:T)->T{x}
fn make<T>()->T{panic!()}
fn entry(a:One,h:Holder<Two>){
    identity(a).run();
    make::<Two>().run();
    h.value.run();
    h.borrow().run();
    Holder::new(One).value.run();
}"#,
    );
    assert_eq!(
        links(d.path(), "entry", "run"),
        ["One", "Two", "Two", "Two", "One"]
    );
}
#[test]
fn dynamic_dispatch_does_not_guess_an_implementation() {
    let d = fixture(
        r#"
trait Task { fn inspect(&self){} fn required(&self); }
impl Task for One{fn inspect(&self){} fn required(&self){}}
fn entry<T:Task>(a:&dyn Task,b:&T){
    a.inspect(); b.inspect(); a.required(); b.required();
}"#,
    );
    assert_eq!(links(d.path(), "entry", "inspect"), ["Task", "Task"]);
    assert_eq!(links(d.path(), "entry", "required"), ["", ""]);
}
#[test]
fn respects_shadowing_ambiguity_and_local_wrapper_names() {
    let d = fixture(
        r#"
struct Option<T>(T);
fn entry(v: Option<One>){
    let a=One{};
    {let a=unknown();a.run();}
    a.run();
    let c=|a|a.run();
    v.unwrap().run();
    let b=if condition(){One{}}else{Two{}};
    b.run();
}"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), ["", "One", "", "", ""]);
}
#[test]
fn changing_only_a_return_type_relinks_unchanged_callers() {
    let d = fixture("mod factory; fn entry(){factory::make().run();}");
    let file = d.path().join("src/factory.rs");
    fs::write(&file, "use super::*; pub fn make()->One{One}").unwrap();
    assert_eq!(links(d.path(), "entry", "run"), ["One"]);
    fs::write(&file, "use super::*; pub fn make()->Two { Two }").unwrap();
    assert_eq!(links(d.path(), "entry", "run"), ["Two"]);
}

#[test]
fn conditional_bindings_and_unit_structs() {
    let d = fixture(
        r#"
fn entry(a:Option<Two>,b:Result<One,()>){
    if let Some(x)=a {x.run();}
    if let Ok(y)=b {y.run();}
    One.run();
    let x=unknown(); x.run();
}"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "One", "One", ""]);
}

#[test]
fn collection_items_survive_iterator_and_option_conversions() {
    let d = fixture(
        r#"
fn entry(mut a:Vec<One>, b:Vec<Two>)->Result<(),()> {
    for item in &a {item.run();}
    for item in b.into_iter().rev() {item.run();}
    a.iter_mut().find(|x| {x.run(); true}).ok_or(())?.run();
    a.iter().next().ok_or_else(||())?.run();
    let mut stack=Vec::new();
    for value in a {stack.push(value);}
    for item in stack.into_iter().rev(){item.run();}
    Ok(())
}"#,
    );
    assert_eq!(
        links(d.path(), "entry", "run"),
        ["One", "Two", "One", "One", "One", "One"]
    );
}

#[test]
fn closure_input_and_output_follow_their_own_bindings() {
    let d = fixture(
        r#"
fn entry(x:One,b:Result<Two,()>){
    let make=|| Two;
    make().run();
    b.ok().filter(|x|{x.run();true}).is_some_and(|x|{x.run();true});
    Some(One).map(|a|a.run());
    for item in [make(),make()] {item.run();}
    x.run();
}"#,
    );
    assert_eq!(
        links(d.path(), "entry", "run"),
        ["Two", "Two", "Two", "One", "Two", "One"]
    );
}

#[test]
fn variant_fields_are_scoped_to_their_arm() {
    let d = fixture(
        r#"
enum Change<T> { Add{item:One}, Edit{item:T} }
fn entry(action:Change<Two>){
    match action {
        Change::Add{item}=>item.run(),
        Change::Edit{item:other}=>other.run()
    }
}"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two"]);
}

#[test]
fn scoped_import_and_macro_call_chain() {
    let d = fixture(
        r#"
mod source;
fn entry(){
    use crate::source::{make as build};
    build().unwrap().run();
    assert!(source::make().unwrap().run());
}
fn unrelated(){build().unwrap().run();}
"#,
    );
    fs::write(
        d.path().join("src/source.rs"),
        "use super::Two; pub fn make()->Option<Two>{Some(Two)}",
    )
    .unwrap();
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "Two"]);
    assert_eq!(links(d.path(), "unrelated", "run"), [""]);
}

#[test]
fn no_guess_for_custom_collections_shadowed_closures_or_mixed_items() {
    let d = fixture(
        r#"
struct Vec<T>{value:T}
fn entry(a:Vec<One>){
    for x in a {x.run();}
    let make=|| One;
    let shadow=|make|make().run();
    for x in [One,Two] {x.run();}
    let mut items=Vec::new();
    items.push(One);
    for x in items {x.run();}
}"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), ["", "", "", ""]);
}

#[test]
fn infer_only_selected_tuple_slot_and_callback_output() {
    let d = fixture(
        r#"
impl One { fn detect()->Option<Self>{Some(Self)} }
fn entry(flag:bool){
    let pair=(Two, unknown());
    pair.0.run();
    pair.1.run();
    let mut value=(!flag).then(One::detect).flatten();
    value.as_mut().expect("present").run();
}"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "", "One"]);
}

#[test]
fn infer_error_and_downcast_target() {
    let d = fixture(
        r#"
use anyhow::Result;
async fn load()->Result<()>{todo!()}
async fn entry(){
    if let Err(e)=load().await {
        if let Some(v)=e.downcast_ref::<Two>() {v.run();}
    }
}"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), ["Two"]);
}

#[test]
fn infer_default_from_struct_update() {
    let d = fixture(
        r#"
impl Default for One { fn default()->Self {Self} }
impl Default for Two { fn default()->Self {Self} }
fn entry(){let _=One{..Default::default()};}
"#,
    );
    assert_eq!(links(d.path(), "entry", "default"), ["One"]);
}

#[test]
fn derived_default_does_not_call_inherent_method() {
    let d = fixture(
        r#"
#[derive(Default)] struct Config { value:usize }
impl Config { fn default()->Self {Self {value:1}} }
fn entry(){let _=Config{..Default::default()};}
"#,
    );
    assert_eq!(links(d.path(), "entry", "default"), [""]);
}
