use super::*;
use Role::*;
use codegraph_syntax::raw;
use tree_sitter::Node;
pub fn children(n: Node) -> impl Iterator<Item = Node> {
    (0..n.named_child_count())
        .filter_map(move |i| n.named_child(i as u32))
        .filter(|v| !v.is_extra())
}
pub fn literal(s: &str) -> Option<&str> {
    let s = s.trim();
    let q = s.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    s.strip_prefix(q)?
        .strip_suffix(q)
        .filter(|v| !v.contains([q, '\\', '$']) && !v.is_empty() && v.len() <= 512)
}
pub fn identifier(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
pub fn fingerprint(s: &str) -> Option<u128> {
    let path = literal(s)?;
    (!path.contains("..") && !path.contains("://"))
        .then(|| xxhash_rust::xxh3::xxh3_128(path.as_bytes()))
}
pub fn script(program: &str, path: &str) -> Option<Target> {
    let lang = codegraph_languages::PROVIDERS
        .iter()
        .find(|p| p.interpreters.contains(&program))?
        .name;
    (compilation::safe(path) && language(Path::new(path)) == Some(lang))
        .then(|| Target::Script(path.into()))
}

pub fn call(text: &str, n: Node) -> Option<Role> {
    let fun = n
        .child_by_field_name("function")
        .or_else(|| n.named_child(0))?;
    let name = raw(text, fun);
    let args = n.child_by_field_name("arguments")?;
    let path = || fingerprint(raw(text, args.named_child(0)?));
    match name {
        "std::fs::write" | "fs::write" | "fs.writeFile" | "fs.writeFileSync" => {
            Some(Write(path()?))
        }
        "std::fs::read"
        | "std::fs::read_to_string"
        | "fs::read"
        | "fs::read_to_string"
        | "fs.readFile"
        | "fs.readFileSync" => Some(Read(path()?)),
        "input" | "sys.stdin.read" | "sys.stdin.readline" | "stdin.readLineSync" => Some(Input),
        "print" | "sys.stdout.write" | "process.stdout.write" | "console.log" | "stdout.write" => {
            Some(Output)
        }
        "UnixListener::bind" | "std::os::unix::net::UnixListener::bind" => Some(Listen(path()?)),
        "UnixStream::connect"
        | "std::os::unix::net::UnixStream::connect"
        | "net.connect"
        | "net.createConnection" => Some(Connect(path()?)),
        _ => None,
    }
}
