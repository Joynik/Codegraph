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

#[test]
fn async_macros_keep_outer_receivers_and_ignore_patterns() {
    let d = fixture(
        r#"
use tokio::join;
fn entry(a:One,b:Two){
    tokio::select! {
        Some(v) = future() => { a.run(); log!(b.run()); }
        _ = another() => b.run(),
    }
    join!(b.run(),a.run());
    futures::try_join!(a.run(),b.run());
    matches!(a.run(), Some(x) if b.run());
    unknown::select! { _ = another() => a.run() }
}"#,
    );
    assert_eq!(
        links(d.path(), "entry", "run"),
        ["One", "Two", "Two", "One", "One", "Two", "One", "Two"]
    );
    assert!(links(d.path(), "entry", "Some").is_empty());
}

#[test]
fn select_pattern_does_not_reuse_shadowed_receiver() {
    let d = fixture(
        r#"
fn entry(a:One){
    tokio::select! {
        Some(a) = future() => { a.run(); }
        _ = other() => { let a=Two; a.run(); }
    }
}"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), ["", ""]);
}

#[test]
fn select_arm_constructor_and_option_closure() {
    let d = fixture(
        r#"
impl Two {fn create()->Self{Self}}
fn entry(mut item:Option<&mut One>){
    tokio::select!{
        _ = ready() => {
            let b = Two::create();
            b.run();
            if item.as_deref_mut().is_some_and(|v|v.run()) {}
        }
    }
}"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "One"]);
}

#[test]
fn trait_default_and_split_lifetime_impl_resolve() {
    let d = fixture(
        "trait SizedItem{fn size(&self)->usize{1}} struct Wrap<'a>(&'a One); impl SizedItem for Wrap<'_>{} impl<'b> Wrap<'b>{ fn read(&self){self.size(); self.get().run();}} impl<'c> Wrap<'c>{ fn get(&self)->&One{ self.0 }}",
    );
    assert_eq!(links(d.path(), "read", "size"), ["SizedItem"]);
    assert_eq!(links(d.path(), "read", "run"), ["One"]);
}

#[test]
fn inferred_deref_and_iterator_adaptors_preserve_item_type() {
    let d = fixture(
        "struct Handle(One); impl std::ops::Deref for Handle {type Target=One; fn deref(&self)->&One{&self.0}} fn check(h:Handle, xs:Vec<Two>){let a=h;a.run();xs.iter().skip(1).last().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "check", "run"), ["One", "Two"]);
}

#[test]
fn overloaded_conversions_use_evidence_from_both_ends() {
    let d = fixture(
        "struct Target;impl From<One> for Target { fn from(_:One)->Self{Self} } impl From<Two> for Target {fn from(_:Two)->Self{Self}} fn check(x:One,y:Two){Target::from(x);Target::from(y);Target::from(unknown());let z:Target=x.into();}",
    );
    assert_eq!(links(d.path(), "check", "from"), ["Target", "Target", ""]);
    assert_eq!(links(d.path(), "check", "into"), ["Target"]);
}

#[test]
fn associated_output_and_specialized_owners() {
    let d = fixture(
        "trait Read {type Value; fn get(&self)->Self::Value;} struct Wrap<T>(T); impl Read for One {type Value=Two; fn get(&self)->Self::Value{Two}} impl Wrap<One> {fn new()->Self {Self(One)} fn take(self)->One {self.0}} fn check(x:One){x.get().run();Wrap::new().take().run();}",
    );
    assert_eq!(links(d.path(), "check", "run"), ["Two", "One"]);
}

#[test]
fn enum_pattern_supplies_type_even_when_scrutinee_is_external() {
    let d = fixture(
        "enum Value {Item(One)} impl Value { fn check(&self){match self {Self::Item(item)=>item.run()}} } fn external(){match unknown(){ Value::Item(item)=>item.run() }}",
    );
    for name in ["check", "external"] {
        assert_eq!(links(d.path(), name, "run"), ["One"]);
    }
}

#[test]
fn display_conversion_does_not_select_debug() {
    let d = fixture(
        "impl std::fmt::Display for One{fn fmt(&self,f:&mut std::fmt::Formatter)->std::fmt::Result{todo!()}} impl std::fmt::Debug for Two{fn fmt(&self,f:&mut std::fmt::Formatter)->std::fmt::Result{todo!()}} fn check(a:One,b:Two){let x=a;let y=b;x.to_string();y.to_string();}",
    );
    assert_eq!(links(d.path(), "check", "to_string"), ["One", ""]);
}

#[test]
fn enclosing_parameter_selects_conversion() {
    let d = fixture(
        "struct Output; impl From<One> for Output {fn from(x:One)->Self{Self}} fn accept(_:Output){} fn check(x:One){accept(x.into());external(x.into());}",
    );
    assert_eq!(links(d.path(), "check", "into"), ["Output", ""]);
}

#[test]
fn destructured_fields_and_bounded_iterator_outputs() {
    let d = fixture(
        "struct Entry {value:One} fn entries()->impl Iterator<Item=Two> + Clone{todo!()} fn check(e:Entry){let Entry{value:item}=e;item.run();entries().filter_map(|v|Some(v)).next().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "check", "run"), ["One", "Two"]);
}

#[test]
fn qualified_results_and_nested_aliases_keep_origins() {
    let d = fixture(
        "type Inner<T>=Option<T>; type Outer<T>=anyhow::Result<Inner<T>>; fn read()->Outer<One>{todo!()} fn entry()->anyhow::Result<()>{read()?.unwrap().run(); Ok(())}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One"]);
}
#[test]
fn callback_binds_generic_parameters_from_the_other_arguments() {
    let d = fixture(
        "fn each<T,F>(value:T, apply:F) where F:FnOnce(T) {apply(value)} fn entry(a:One,b:Two){each(a,|x|x.run());each(b,|x|x.run());}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two"]);
}
#[test]
fn where_clause_supplies_an_associated_item_and_a_default_method() {
    let d = fixture(
        "trait Read {fn fetch(&self)->One{One}} fn entry<I,R>(mut input:I,reader:R) where I:Iterator<Item=Two>,R:Read {input.next().unwrap().run();reader.fetch().run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "One"]);
}
#[test]
fn expected_field_and_return_types_drive_conversions() {
    let d = fixture(
        "struct Target; struct Container {value:Target} impl From<One> for Target {fn from(_:One)->Self{Self}} fn entry(a:One)->Target{let c=Container{value:a.into()};return a.into();}",
    );
    assert_eq!(links(d.path(), "entry", "into"), ["Target", "Target"]);
}
#[test]
fn generic_owner_binds_callback_and_associated_output() {
    let d = fixture(
        "struct List<T>(T);impl<T> List<T>{fn visit(&self,f:impl Fn(&T)){f(&self.0)}} trait Mapper {type Output;fn get(&self)->Option<Self::Output>;}impl Mapper for Two {type Output=One;fn get(&self)->Option<Self::Output>{todo!()}}fn entry(list:List<Two>,b:Two){list.visit(|v|v.run());b.get().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "One"]);
}

#[test]
fn distinguish_specialized_method_overloads() {
    let d = fixture(
        "struct Wrap<T>(T); impl Wrap<One>{fn take(self)->One{self.0}} impl Wrap<Two>{fn take(self)->Two{self.0}} fn entry(a:Wrap<One>,b:Wrap<Two>){a.take().run();b.take().run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two"]);
}
#[test]
fn apply_conversion_constraint_using_the_outer_receiver() {
    let d = fixture(
        "struct Target;struct Bag<T>(T); impl From<One> for Target{fn from(_:One)->Self{Self}} impl<T> Bag<T>{fn add(&self,t:T){}} fn entry(a:One,bag:Bag<Target>){bag.add(a.into());}",
    );
    assert_eq!(links(d.path(), "entry", "into"), ["Target"]);
}
#[test]
fn deref_wrappers_and_borrowed_collections() {
    let d = fixture(
        "fn entry(a:Box<One>,b:std::cell::RefCell<Two>,m:std::collections::HashMap<usize,One>){a.as_ref().run(); b.borrow().run();for v in m.values(){v.run();}}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two", "One"]);
}

#[test]
fn lifetime_alias_reaches_concrete_method_and_return_type() {
    let d = fixture(
        "struct View<'a,T>(&'a T);impl<'a,T> View<'a,T>{fn read(&self)->&T{self.0}} type Alias<'a>=View<'a,One>; fn entry(a:Alias){a.read().run();}",
    );
    assert_eq!(links(d.path(), "entry", "read"), ["View<'a,T>"]);
    assert_eq!(links(d.path(), "entry", "run"), ["One"]);
}
#[test]
fn defaults_require_a_proven_blanket_bound() {
    let d = fixture(
        "trait Seed{} trait Grow{fn grow(&self)->Two{Two}} impl Seed for One{} impl<T> Grow for T where T:Seed{} fn entry(a:One,b:Two){a.grow().run();b.grow();}",
    );
    assert_eq!(links(d.path(), "entry", "grow"), ["Grow", ""]);
    assert_eq!(links(d.path(), "entry", "run"), ["Two"]);
}
#[test]
fn generic_from_uses_the_concrete_source_argument() {
    let d = fixture(
        "struct Input<T>(T);struct Output;impl From<Input<One>> for Output{fn from(_:Input<One>)->Self{Self}}impl From<Input<Two>> for Output{fn from(_:Input<Two>)->Self{Self}}fn entry(a:Input<One>,b:Input<Two>){Output::from(a);Output::from(b);Output::from(unknown());}",
    );
    assert_eq!(links(d.path(), "entry", "from"), ["Output", "Output", ""]);
}

#[test]
fn conversion_inside_a_wrapper_uses_the_declared_destination() {
    let d = fixture(
        "struct Output;impl From<One> for Output{fn from(_:One)->Self{Self}}fn entry(a:One)->Result<Option<Output>,()>{Ok(Some(a.into()))}",
    );
    assert_eq!(links(d.path(), "entry", "into"), ["Output"]);
}
#[test]
fn custom_iterators_and_for_loops_keep_item_types() {
    let d = fixture(
        "struct Items;impl Iterator for Items{type Item=One; fn next(&mut self)->Option<Self::Item>{None}}fn entry(xs:Items,ys:Items){for x in xs{x.run()} ys.map(|v|v.run());}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "One"]);
}

#[test]
fn map_or_slice_iter_and_partition_callbacks() {
    let d = fixture(
        "fn walk(xs:&[One])->std::slice::Iter<'_,One>{xs.iter()}fn entry(xs:&[One],y:Option<Two>){for x in walk(xs){x.run();}xs.partition_point(|v|{v.run();true});y.map_or((),|inner|inner.run());}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "One", "Two"]);
}
#[test]
fn custom_index_output_and_deref_slice() {
    let d = fixture(
        "struct Map;impl std::ops::Index<usize> for Map{type Output=Two;fn index(&self,n:usize)->&Self::Output{todo!()}} struct Rows; impl std::ops::Deref for Rows{type Target=[One];fn deref(&self)->&Self::Target{todo!()}}fn entry(m:Map,xs:Rows){m[0].run();xs.iter().next().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "One"]);
}
#[test]
fn parse_type_arguments_pin_the_conversion() {
    let d = fixture(
        "impl std::str::FromStr for One {type Err=();fn from_str(_: &str)->Result<Self,Self::Err>{Ok(One)}} fn entry(){\"abc\".parse::<One>().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "entry", "parse"), ["One"]);
    assert_eq!(links(d.path(), "entry", "run"), ["One"]);
}

#[test]
fn fallible_conversions_keep_separate_targets() {
    let d = fixture(
        "struct Out;impl TryFrom<One> for Out {type Error=();fn try_from(_:One)->Result<Self,()>{Ok(Out)}}fn entry(a:One,b:One)->Result<(),()>{let _:Out=a.try_into()?;let _:Result<Out,()>=b.try_into();Ok(())}fn unknown(x:One){x.try_into();}",
    );
    assert_eq!(links(d.path(), "entry", "try_into"), ["Out", "Out"]);
    assert_eq!(links(d.path(), "unknown", "try_into"), [""]);
}
#[test]
fn parameter_and_slice_patterns_project_each_binding() {
    let d = fixture(
        "fn entry((a,b):(One,Two),xs:&[One]){a.run();b.run();let [first,..]=xs else{return};first.run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two", "One"]);
}

#[test]
fn borrowed_variant_dispatches_through_the_reference_impl_only_for_double_borrows() {
    let d = fixture(
        "trait Visit{fn visit(&self);}impl Visit for One{fn visit(&self){}}impl<T> Visit for &T where T:Visit{fn visit(&self){T::visit(self)}}enum Item<'a>{Borrowed(&'a One),Owned(One)} impl Item<'_>{fn entry(&self){match self{Self::Borrowed(x)=>x.visit(),Self::Owned(x)=>x.visit()}}}",
    );
    assert_eq!(links(d.path(), "entry", "visit"), ["&T", "One"]);
}
#[test]
fn double_borrow_and_explicit_deref() {
    let d = fixture(
        "trait Visit{fn visit(&self);} impl Visit for One{fn visit(&self){}}impl<T:Visit> Visit for &T{fn visit(&self){T::visit(self)}}fn entry(x:&&One){x.visit();(*x).visit();}",
    );
    assert_eq!(links(d.path(), "entry", "visit"), ["&T", "One"]);
}
#[test]
fn iterator_adapters_retain_element_and_fallible_values() {
    let d = fixture(
        "fn entry(xs:Vec<One>, ys:Option<Result<Two,()>>){xs.iter().rev().nth_back(1).unwrap().run();ys.transpose().unwrap().unwrap().run();xs.iter().flat_map(|x|Some(x)).next().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two", "One"]);
}
#[test]
fn expected_conversion_through_result_and_option_chains() {
    let d = fixture(
        "struct Out;impl From<One> for Out{fn from(_:One)->Self{Self}}fn entry(a:One)->Option<Out>{Some(a).map(|x| x.into())}",
    );
    assert_eq!(links(d.path(), "entry", "into"), ["Out"]);
}

#[test]
fn resolve_self_and_match_destinations_and_keep_converted_results() {
    let d = fixture(
        "struct Out;impl From<One> for Out{fn from(_:One)->Self{Self}}impl From<Two> for Out{fn from(_:Two)->Self{Self}}impl Out{fn entry(x:One,y:Two,v:bool)->Self{match v{true=>x.into(),false=>Self::from(y)}}}",
    );
    assert_eq!(links(d.path(), "entry", "into"), ["Out"]);
    assert_eq!(links(d.path(), "entry", "from"), ["Out"]);
}
#[test]
fn sort_comparator_and_nested_patterns() {
    let d = fixture(
        "struct Row{pair:(One,Two)}fn entry(rows:&mut [Row]){rows.sort_by(|a,b|{a.pair.0.run();b.pair.1.run();std::cmp::Ordering::Equal}); for Row{pair:(x,y)} in rows{x.run();y.run();}}",
    );
    assert_eq!(
        links(d.path(), "entry", "run"),
        ["One", "Two", "One", "Two"]
    );
}
#[test]
fn conversion_does_not_use_shadowed_map() {
    let d = fixture(
        "struct Out;impl From<One> for Out{fn from(_:One)->Self{Self}}struct Custom;impl Custom{fn map(&self,_:impl Fn(One)->Two)->Option<Out>{None}}fn entry(c:Custom)->Option<Out>{c.map(|x|x.into())}",
    );
    assert_eq!(links(d.path(), "entry", "into"), [""]);
}

#[test]
fn overload_by_first_argument_and_return_chain() {
    let d = fixture(
        "struct Item<'a>(&'a str);trait Show<T>{fn show(&self,x:T)->One;}trait Other{fn show(&self,x:One)->Two;}impl<T> Show<T> for Item<'_>{fn show(&self,x:T)->One{One}}impl Other for Item<'_>{fn show(&self,x:One)->Two{Two}}fn make()->Item<'static>{Item(\"\")}fn entry(a:Two){make().show(a).run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One"]);
}
#[test]
fn generic_borrowed_field_patterns() {
    let d = fixture(
        "trait Visit<C>{fn visit(&self);}impl Visit<u8> for One{fn visit(&self){}}impl<T,C> Visit<C> for &T where T:Visit<C>{fn visit(&self){T::visit(self)}} struct Row<'a>{item:&'a One} impl Row<'_>{fn entry(&self){let Row{item}=self;item.visit();}}",
    );
    assert_eq!(links(d.path(), "entry", "visit"), ["&T"]);
}

#[test]
fn borrowed_receiver_prefers_visible_trait_default_before_by_value() {
    let d = fixture(
        "trait V{fn inspect(&self)->One{One}}impl V for Two{} impl Two{fn inspect(self)->Two{self}}fn entry(xs:&[Two],x:Two){for item in xs{item.inspect().run();}x.inspect().run();}",
    );
    assert_eq!(links(d.path(), "entry", "inspect"), ["V", "Two"]);
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two"]);
}
#[test]
fn typed_wrapper_argument_and_result_error() {
    let d = fixture(
        "struct Out; impl From<One> for Out{fn from(_:One)->Self{Self}}fn take(_:Option<Out>){}fn entry(x:One,y:One)->Result<(),Out>{take(Some(x.into()));Err(y.into())}",
    );
    assert_eq!(links(d.path(), "entry", "into"), ["Out", "Out"]);
}
#[test]
fn return_types_across_iterator_and_result_adapters() {
    let d = fixture(
        "fn entry(xs:Vec<One>,v:Result<Option<Two>,One>){xs.iter().chain(xs.iter()).peekable().peek().unwrap().run();v.transpose().unwrap().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two"]);
}
#[test]
fn explicit_struct_patterns_constrain_unknown_callbacks() {
    let d = fixture(
        "struct Row{item:One} fn entry(){external(|Row{item}|item.run());let Row{item:x}=external_value();x.run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "One"]);
}
#[test]
fn string_and_collection_iterators_propagate_through_functions() {
    let d = fixture(
        "fn chars(s:&str)->impl Iterator<Item=char>+'_ {s.chars()} fn entry(a:Option<One>,b:Result<Two,()>){a.iter().next().unwrap().run();b.iter().next().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two"]);
}

#[test]
fn custom_iterator_uses_declared_item_instead_of_collection_borrow() {
    let d = fixture(
        "trait View{fn view(&self)->One{One}}impl View for Two{}impl Two{fn view(self)->Two{self}}struct Rows(Vec<Two>);impl IntoIterator for &Rows{type Item=Two;type IntoIter=std::vec::IntoIter<Two>;fn into_iter(self)->Self::IntoIter{todo!()}}fn iter(xs:&[Two])->impl Iterator<Item=&Two>{xs.iter()}fn entry(rows:&Rows,xs:&[Two]){for item in rows{item.view();}for item in iter(xs){item.view();}}",
    );
    assert_eq!(links(d.path(), "entry", "view"), ["Two", "View"]);
}
#[test]
fn rust_this_is_an_ordinary_binding() {
    let d = fixture("impl One{fn entry(&self,this:Two){this.run();self.run();}}");
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "One"]);
}

#[test]
fn generic_defaults_and_const_parameters_cross_aliases() {
    let d = fixture(
        "struct Boxed<T=One,const N:usize=2>(T); impl<T,const N:usize> Boxed<T,N>{fn get(&self)->&T{&self.0}}type Named<const N:usize>=Boxed<Two,N>;fn entry(a:Boxed,b:Named<5>){a.get().run();b.get().run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two"]);
}
#[test]
fn inherent_alias_uses_its_own_specialization() {
    let d = fixture(
        "struct Item<T=One>(T);type Pair=Item<Option<Two>>;impl Item{fn read(self)->One{One}}impl Pair{fn read(self)->Two{Two}} fn entry(x:Item,y:Pair){x.read().run();y.read().run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two"]);
}
#[test]
fn macro_declarations_do_not_leak_from_unknown_macros() {
    let d = fixture(
        "bitflags::bitflags!{pub struct Flags:u8{const A=1;}}impl Flags{fn read(&self)->One{One}} mystery!{struct Other:u8{}}impl Other{fn read(&self)->Two{Two}}fn entry(x:Flags,y:Other){x.read().run();y.read().run();}",
    );
    assert_eq!(links(d.path(), "entry", "read"), ["Flags", ""]);
}
#[test]
fn iterator_extension_body_requires_a_local_trait() {
    let d = fixture(
        "trait Extra<T>{fn first_item(self)->T;} impl<I,T> Extra<T> for I where I:Iterator<Item=T>{fn first_item(self)->T{todo!()}} fn entry(xs:Vec<One>){xs.into_iter().first_item().run();}",
    );
    assert_eq!(links(d.path(), "entry", "first_item"), ["I"]);
    assert_eq!(links(d.path(), "entry", "run"), ["One"]);
}
#[test]
fn later_call_supplies_conversion_type() {
    let d = fixture(
        "struct Out; impl From<One> for Out{fn from(_:One)->Self{Self}} impl Out{fn inspect(&self){}}fn take(_:Out){}fn entry(x:One){let value=x.into();value.inspect();take(value)}",
    );
    assert_eq!(links(d.path(), "entry", "into"), ["Out"]);
    assert_eq!(links(d.path(), "entry", "inspect"), ["Out"]);
}
#[test]
fn iterator_and_result_branches_keep_both_parameters() {
    let d = fixture(
        "fn entry(xs:Vec<One>,x:Result<One,Two>){xs.into_iter().min_by_key(|_|0).unwrap().run();x.map(|a|a).err().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two"]);
}
#[test]
fn reference_elements_and_borrowed_into_iter() {
    let d = fixture(
        "trait Visit{fn visit(&self);}impl Visit for One{fn visit(&self){}}impl<T:Visit> Visit for &T{fn visit(&self){T::visit(self)}}struct Rows;impl IntoIterator for Rows{type Item=One;type IntoIter=std::vec::IntoIter<One>;fn into_iter(self)->Self::IntoIter{todo!()}}impl IntoIterator for &Rows{type Item=Two;type IntoIter=std::vec::IntoIter<Two>;fn into_iter(self)->Self::IntoIter{todo!()}}fn entry(xs:&[&One],rows:Rows){for x in xs{x.visit();}xs.first().unwrap().visit();(&rows).into_iter();}",
    );
    assert_eq!(links(d.path(), "entry", "visit"), ["&T", "&T"]);
    assert_eq!(links(d.path(), "entry", "into_iter"), ["&Rows"]);
}
#[test]
fn conversion_does_not_cross_a_shadow() {
    let d = fixture(
        "struct Out;impl From<One> for Out{fn from(_:One)->Self{Self}}fn take(_:Out){}fn entry(x:One){let a=x.into();let a=Out;take(a);}",
    );
    assert_eq!(links(d.path(), "entry", "into"), [""]);
}
#[test]
fn nested_enum_references_in_named_fields() {
    let d = fixture(
        "enum Val<'a>{Named{inner:&'a One}}trait Visit{fn visit(&self);}impl Visit for One{fn visit(&self){}}impl<T:Visit> Visit for &T{fn visit(&self){T::visit(self)}}fn entry(v:&Val){match v {Val::Named{inner}=>inner.visit()}}",
    );
    assert_eq!(links(d.path(), "entry", "visit"), ["&T"]);
}

#[test]
fn alias_in_enum_pattern_and_nested_payload() {
    let d = fixture(
        "enum Wrap<T>{Value(T)}type Name=Wrap<One>;fn entry(x:Name){match x{Name::Value(v)=>v.run()}}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One"]);
}
#[test]
fn typed_results_in_slices() {
    let d = fixture(
        "fn entry(a:&[One]){a.split_first().unwrap().0.run();a.windows(2).next().unwrap()[0].run();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "One"]);
}
#[test]
fn integer_conversions_need_a_unique_applicable_implementation() {
    let d = fixture(
        "struct Size;impl From<u32> for Size{fn from(_:u32)->Self{Self}}impl From<u64> for Two{fn from(_:u64)->Self{Self}}impl From<u32> for Two{fn from(_:u32)->Self{Self}}fn entry(){let _:Size=10.into();let _:Two=4_u64.into();let _:Two=5.into();}",
    );
    assert_eq!(links(d.path(), "entry", "into"), ["Size", "Two", ""]);
}
#[test]
fn typed_enum_constructor_supplies_destination() {
    let d = fixture(
        "struct Size;impl From<One> for Size{fn from(_:One)->Self{Self}}enum Value{Entry(Size)} fn entry(x:One)->Value{Value::Entry(x.into())}",
    );
    assert_eq!(links(d.path(), "entry", "into"), ["Size"]);
}
#[test]
fn infer_generic_result_from_later_use_without_changing_call_target() {
    let d = fixture(
        "struct Holder<T>(T);impl<T> Holder<T>{fn read(&self)->&T{&self.0}}fn fresh<T>()->Holder<T>{todo!()}fn take(_:Holder<One>){}fn entry(){let v=fresh();v.read().run();take(v);}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One"]);
}

#[test]
fn container_values_and_callbacks_constrain_conversions() {
    let d = fixture(
        "struct Out;impl From<One> for Out{fn from(_:One)->Self{Self}}fn convert(_:One)->Two{Two}fn entry(mut v:Vec<Out>,mut m:std::collections::HashMap<u8,Out>,a:One,b:One,items:Vec<One>){v.push(a.into());m.insert(0,b.into());items.into_iter().map(convert).next().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "entry", "into"), ["Out", "Out"]);
    assert_eq!(links(d.path(), "entry", "run"), ["Two"]);
}
#[test]
fn source_and_target_types_for_try_conversion_and_result_map_err() {
    let d = fixture(
        "struct Out;impl TryFrom<One> for Out{type Error=();fn try_from(_:One)->Result<Self,()>{Ok(Out)}}fn entry(v:Result<One,Two>,x:One){let _:Out=x.try_into().unwrap();let mapped=v.map_err(|e|{e.run();One});mapped.err().unwrap().run();}",
    );
    assert_eq!(links(d.path(), "entry", "try_into"), ["Out"]);
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "One"]);
}

#[test]
fn reference_patterns_remove_one_layer_but_slice_patterns_preserve_it() {
    let d = fixture(
        "trait View{fn view(&self)->One{One}}impl View for Two{}impl Two{fn view(self)->Two{self}}struct Row{item:Two}fn entry(rows:&[Row],items:&[Two]){if let [Row{item}] = rows{item.view();}for &v in items{v.view();}}",
    );
    assert_eq!(links(d.path(), "entry", "view"), ["View", "Two"]);
}
#[test]
fn iterator_last_and_slice_last_have_distinct_receivers() {
    let d = fixture(
        "trait View{fn view(&self)->One{One}}impl View for Two{}impl Two{fn view(self)->Two{self}}fn values()->impl Iterator<Item=Two>{todo!()}fn entry(xs:&[Two]){values().last().unwrap().view();xs.last().unwrap().view();}",
    );
    assert_eq!(links(d.path(), "entry", "view"), ["Two", "View"]);
}

#[test]
fn chained_container_projections() {
    let d = fixture(
        r#"
fn entry(mut xs: Vec<One>, other: Option<Two>) {
    xs.sort_by_cached_key(|x| { x.run(); 0 });
    if let Some((a,b)) = xs.pop().zip(other) { a.run(); b.run(); }
}"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "One", "Two"]);
}

#[test]
fn guard_binding_shadows_only_inside_the_arm() {
    let d = fixture(
        "fn entry(x:One, y:Option<Two>, flag:bool){match flag {true if let Some(x)=y => x.run(), _=>x.run()}}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "One"]);
}

#[test]
fn nested_return_preserves_borrowed_elements() {
    let d = fixture(
        "trait Visit{fn visit(&self);}impl Visit for One{fn visit(&self){}}impl<T:Visit> Visit for &T{fn visit(&self){T::visit(self)}}fn rows()->Option<Vec<&'static One>>{None}fn entry()->Option<()>{let xs=rows()?; xs.first()?.visit(); Some(())}",
    );
    assert_eq!(links(d.path(), "entry", "visit"), ["&T"]);
}

#[test]
fn owned_iteration_and_primitive_conversion() {
    let d = fixture(
        "struct Batch;impl IntoIterator for Batch{type Item=Two;type IntoIter=std::vec::IntoIter<Two>;fn into_iter(self)->Self::IntoIter{todo!()}}impl From<One> for usize{fn from(_:One)->Self{0}}fn entry(xs:Batch,a:One){for x in xs{x.run();}let n:usize=a.into();}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["Two"]);
    assert_eq!(links(d.path(), "entry", "into"), ["usize"]);
}

#[test]
fn probe_uses_qualified_trait_for_shared_method_names() {
    let d = fixture(
        r#"
struct Val;
trait A { fn read(&self)->One; }
trait B { fn read(&self)->Two; }
impl A for Val {fn read(&self)->One{One}}
impl B for Val {fn read(&self)->Two{Two}}
fn entry(v:Val){A::read(&v).run(); B::read(&v).run();}
"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One", "Two"]);
}

#[test]
fn qualified_trait_rejects_an_unrelated_implementation() {
    let d = fixture(
        r#"
struct Val;
trait A { fn read(&self)->One; }
trait B { fn read(&self)->Two; }
impl A for Val {fn read(&self)->One{One}}
fn entry<T:B>(v:T){B::read(&v).run();}
"#,
    );
    assert_eq!(links(d.path(), "entry", "run"), [""]);
}

#[test]
fn qualified_assertion_inputs_preserve_receiver_types() {
    let d = fixture(
        "fn entry(a: One){ snapbox::assert_data_eq!(a.run(), expected); opaque!(a.run()); }",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["One"]);
}

#[test]
fn lint_attributes_on_pattern_fields_keep_locations() {
    let d = fixture(
        "struct Row{value:One}\nfn entry(r:Row){let Row{ #[expect(deprecated)] value }=r; value.run();}",
    );
    let root = d.path().canonicalize().unwrap();
    Index::refresh(&root).unwrap();
    let index = Index::current(&root).unwrap();
    let graph = index.graph().unwrap();
    assert!(!graph.files[0].incomplete);
    assert_eq!(
        graph
            .definitions()
            .find(|(_, f)| f.name == "entry")
            .unwrap()
            .1
            .line,
        3
    );
}

#[test]
fn macro_result_and_field_chains_use_the_declared_return_type() {
    let d = fixture(
        "struct Boxed{inner: One} impl Boxed{fn load(&self)->Option<Two>{None}} fn entry(v: Boxed)->Option<()>{assert!(v.load()?.run()); assert!(v.inner.run()); Some(())}",
    );
    assert_eq!(links(d.path(), "entry", "run"), ["Two", "One"]);
}
