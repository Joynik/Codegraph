//! Collect call sites without retaining syntax trees in the analysis database.
use super::*;
use ra_ap_ide::FileId;

#[derive(Default)]
pub(super) struct Discovery {
    pub guards: profiles::Guards,
    pub definitions: Vec<codegraph_api::NativeDefinition>,
    pub defs: Vec<((FileId, TextSize), Point)>,
    pub callers: Vec<Point>,
    pub work: Vec<Work>,
}

pub(super) fn inspect(
    i: usize,
    path: &Path,
    file_id: FileId,
    text: &str,
    graph: bool,
) -> Result<Discovery> {
    let file = ra_ap_syntax::SourceFile::parse(text, ra_ap_syntax::Edition::CURRENT).tree();
    let mut result = Discovery::default();
    if graph && text.contains("cfg") {
        result.guards.collect(i, path, &file);
    }
    let starts: Vec<_> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(p, _)| p + 1))
        .collect();
    let point = |offset: TextSize| {
        let pos = usize::from(offset);
        let line = starts.partition_point(|&n| n <= pos);
        (i, line, text[starts[line - 1]..pos].chars().count() + 1)
    };
    for func in file.syntax().descendants().filter_map(ast::Fn::cast) {
        let Some(name) = func.name() else { continue };
        let Some(body) = func.body() else { continue };
        let pos = name.syntax().text_range().start();
        let caller = point(pos);
        if graph {
            use ra_ap_syntax::ast::HasAttrs;
            let owner = func
                .syntax()
                .ancestors()
                .find_map(|n| {
                    if let Some(item) = ast::Impl::cast(n.clone()) {
                        let ty = item.self_ty()?.syntax().text().to_string();
                        return Some(ty.split('<').next()?.rsplit("::").next()?.trim().to_owned());
                    }
                    ast::Trait::cast(n)?.name().map(|v| v.text().to_string())
                })
                .unwrap_or_default();
            let test = func.attrs().any(test_attribute)
                || func.syntax().ancestors().any(|node| {
                    if let Some(m) = ast::Module::cast(node.clone()) {
                        return m.name().is_some_and(|n| n.text() == "tests")
                            || m.attrs().any(test_attribute);
                    }
                    ast::Impl::cast(node).is_some_and(|i| i.attrs().any(test_attribute))
                });
            result.definitions.push(codegraph_api::NativeDefinition {
                at: caller,
                name: name.text().to_string(),
                owner,
                end: point(body.syntax().text_range().end()).1,
                test,
            });
        }
        result.defs.push(((file_id, pos), caller));
        let mut sites = vec![];
        let mut walk = body.syntax().preorder();
        while let Some(event) = walk.next() {
            let ra_ap_syntax::WalkEvent::Enter(node) = event else {
                continue;
            };
            if ast::Fn::can_cast(node.kind()) {
                walk.skip_subtree();
                continue;
            }
            if let Some(method) = ast::MethodCallExpr::cast(node.clone()) {
                if let Some(n) = method.name_ref() {
                    sites.push(n.syntax().text_range().start())
                }
            } else if let Some(call) = ast::CallExpr::cast(node.clone()) {
                if let Some(ast::Expr::PathExpr(p)) = call.expr()
                    && let Some(n) = p
                        .path()
                        .and_then(|p| p.segment())
                        .and_then(|s| s.name_ref())
                {
                    sites.push(n.syntax().text_range().start())
                }
            } else if let Some(call) = ast::MacroCall::cast(node)
                && let Some(tokens) = call.token_tree()
            {
                // Inspect literal tokens in arguments without expanding any macros.
                let mut prev = None;
                for token in tokens
                    .syntax()
                    .descendants_with_tokens()
                    .filter_map(|e| e.into_token())
                {
                    if token.kind().is_trivia() {
                        continue;
                    }
                    if token.kind() == SyntaxKind::L_PAREN
                        && let Some(offset) = prev
                    {
                        sites.push(offset)
                    }
                    prev = (token.kind() == SyntaxKind::IDENT).then(|| token.text_range().start());
                }
            }
        }
        sites.sort_unstable();
        sites.dedup();
        if !sites.is_empty() {
            let id = u32::try_from(result.callers.len())?;
            result.callers.push(caller);
            for offset in sites {
                let (_, line, column) = point(offset);
                result.work.push(Work {
                    pos: FilePosition { file_id, offset },
                    caller: id,
                    line: line.try_into()?,
                    column: column.try_into()?,
                });
            }
        }
    }
    Ok(result)
}
