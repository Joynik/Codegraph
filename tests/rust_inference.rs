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
