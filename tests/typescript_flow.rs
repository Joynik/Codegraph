//! Exercise the syntax graph without a language server.
use std::fs;

fn links(files: &[(&str, &str)]) -> Vec<(String, String, bool)> {
    let d = tempfile::tempdir().unwrap();
    for (name, text) in files {
        fs::write(d.path().join(name), text).unwrap();
    }
    let index = codegraph::Index::isolated(&d.path().canonicalize().unwrap()).unwrap();
    let graph = index.graph().unwrap();
    let mut out = vec![];
    for (_, f) in graph.definitions() {
        for call in &f.calls {
            if let Some(id) = call.to {
                out.push((f.label(), graph.function(id).label(), call.callback));
            }
        }
    }
    out
}

#[test]
fn lazy_default_and_named_exports_and_awaited_import() {
    let result = links(&[
        (
            "app.tsx",
            r#"import {lazy as load} from 'react';
 const Page=load(()=>import('./page'));
 const More=load(()=>import('./page').then(m=>({default:m.Detail})));
 export async function App(){(await import('./page')).fetchData();return <><Page/><More/></>}"#,
        ),
        (
            "page.tsx",
            "export default function Home(){} export function Detail(){} export function fetchData(){}",
        ),
    ]);
    for name in ["Home", "Detail", "fetchData"] {
        assert!(
            result.contains(&("App".into(), name.into(), false)),
            "{result:?}"
        );
    }
}

#[test]
fn forwards_renamed_props_through_a_literal_spread() {
    let result = links(&[(
        "app.tsx",
        r#"
function App(){function save(){} return <Middle go={save}/>;}
function Middle({go}){return <Leaf {...{go}}/>}
function Leaf({go:submit}){return <button onClick={()=>submit()}/>}
"#,
    )]);
    assert!(
        result.contains(&("Leaf".into(), "App.save".into(), true)),
        "{result:?}"
    );
}

#[test]
fn competing_handlers_and_local_parameters_do_not_resolve() {
    let result = links(&[(
        "app.tsx",
        r#"
function one(){} function two(){}
function App(){return <><Child go={one}/><Child go={two}/></>}
function Child({go}){go();return <button onClick={(go)=>go()}/>}
"#,
    )]);
    assert!(!result.iter().any(|(a, _, _)| a == "Child"), "{result:?}");
}

#[test]
fn tests_keep_their_callback_calls() {
    for (lib, name) in [
        ("vitest", "it"),
        ("@jest/globals", "test"),
        ("@playwright/test", "test"),
    ] {
        let src = format!(
            "import {{ {name} }} from '{lib}'; function check(){{}} {name}('case',()=>{{ expect(()=>check()); }});"
        );
        let result = links(&[("sample.test.ts", &src)]);
        assert!(
            result.contains(&("test: case".into(), "check".into(), false)),
            "{result:?}"
        );
    }
}
#[test]
fn typed_calls_follow_fields_promises_and_collection_items() {
    let result = links(&[
        (
            "model.ts",
            "export class Worker { run(){} } export async function load(): Promise<Worker> {return new Worker()}",
        ),
        (
            "app.ts",
            r#"import {Worker as Job, load} from './model';
 class Holder { job: Job; work(){this.job.run()} }
 async function execute(job: Job, jobs: Job[]){
 job.run(); (await load()).run(); jobs[0].run(); jobs.forEach(item=>item.run());
 for(const entry of jobs){ entry.run() }
 }"#,
        ),
    ]);
    assert_eq!(
        result
            .iter()
            .filter(|(_, to, _)| to == "Worker.run")
            .count(),
        6,
        "{result:?}"
    );
}

#[test]
fn custom_hook_members_and_memoized_results() {
    let result = links(&[(
        "ui.tsx",
        r#"import {useMemo, useCallback as wrap} from 'react';
 class Worker { run(){} }
 function useActions(){function save(){} return {save};}
 function Panel(){const api=useActions(); api.save();
 const job=useMemo(()=>new Worker(),[]); job.run();
 const retry=wrap(()=>job.run(),[]); retry();
 const again=useMemo(()=>()=>job.run(),[]); again();}
 "#,
    )]);
    for name in [
        "Worker.run",
        "useActions.save",
        "Panel.retry",
        "Panel.again",
    ] {
        assert!(
            result.contains(&("Panel".into(), name.into(), false)),
            "{result:?}"
        );
    }
}

#[test]
fn unresolved_computed_import_does_not_match_by_name() {
    let result = links(&[
        (
            "app.tsx",
            "import {lazy} from 'react'; const Page=lazy(()=>import(path));function App(){return <Page/>}",
        ),
        ("page.tsx", "export default function Page(){}"),
    ]);
    assert!(result.is_empty(), "{result:?}");
}

#[test]
fn dynamic_namespace_requires_an_awaited_literal_and_respects_shadowing() {
    let result = links(&[
        ("api.ts", "export function send(){}"),
        (
            "app.ts",
            r#"async function main(){
 const api=await import('./api');
 api.send();
 import('./api').send();
 function inner(api:any){api.send()}
 }"#,
        ),
    ]);
    assert_eq!(result, [("main".into(), "send".into(), false)]);
}

#[test]
fn an_inline_handler_is_recorded_without_moving_its_calls() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("app.tsx"),
        "function save(){} function App(){return <button onClick={()=>save()}/>}",
    )
    .unwrap();
    let index = codegraph::Index::isolated(&d.path().canonicalize().unwrap()).unwrap();
    let graph = index.graph().unwrap();
    assert!(
        graph.files[0]
            .relations
            .iter()
            .any(|r| r.kind == "handler" && r.symbol == "onClick" && r.detail == "button")
    );
    let (_, app) = graph.definitions().find(|(_, f)| f.name == "App").unwrap();
    assert!(app.calls.iter().any(|c| c.to.is_some() && c.name == "save"));
}

#[test]
fn forwarding_relinks_when_only_the_parent_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("leaf.tsx"), "export function Leaf({go}){go()}").unwrap();
    for name in ["save", "cancel"] {
        fs::write(root.join("app.tsx"),format!("import {{Leaf}} from './leaf'; function save(){{}} function cancel(){{}} function App(){{return <Leaf go={{{name}}}/>}}")).unwrap();
        codegraph::Index::refresh(&root).unwrap();
        let index = codegraph::Index::current(&root).unwrap();
        let g = index.graph().unwrap();
        let call = g
            .definitions()
            .find(|(_, f)| f.name == "Leaf")
            .unwrap()
            .1
            .calls
            .first()
            .unwrap();
        assert!(call.callback && call.forwarded_call());
        assert_eq!(g.function(call.to.unwrap()).name, name);
    }
}

#[test]
fn review_reassign_and_keys() {
    let result = links(&[(
        "x.ts",
        r#"
class A {save(){}}
class B {save(){}}
function run(){let x=new A(); x=new B(); x.save();}
function keys(items:A[]){for(const k in items){ k.save(); }}
function values(items:A[]){for(const v of items){ v.save(); }}
"#,
    )]);
    assert!(
        result.iter().any(|(a, b, _)| a == "run" && b == "B.save"),
        "{result:?}"
    );
    assert!(
        !result.iter().any(|(a, b, _)| a == "keys" && b == "A.save"),
        "{result:?}"
    );
    assert!(
        result
            .iter()
            .any(|(a, b, _)| a == "values" && b == "A.save"),
        "{result:?}"
    );
}

#[test]
fn let_in_for_does_not_escape() {
    let result = links(&[(
        "x.ts",
        "class A{save(){}} class B{save(){}} function f(){let x=new A(); for(let x=new B(); flag();){x.save()} x.save()}",
    )]);
    for target in ["A.save", "B.save"] {
        assert!(
            result.iter().any(|(a, b, _)| a == "f" && b == target),
            "{result:?}"
        );
    }
}

#[test]
fn writes_respect_nested_scopes_and_parameters() {
    let rows = links(&[(
        "a.ts",
        "class A{save(){}} class B{save(){}} function run(){let x=new A(); function inner(x:B){x=new B();} {let x=new B();x=new B();} x.save();} function change(){let x=new A();x=new B();x=new A();x.save();}",
    )]);
    for f in ["run", "change"] {
        assert!(
            rows.iter().any(|(a, b, _)| a == f && b == "A.save"),
            "{rows:?}"
        );
    }
}
