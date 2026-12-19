use super::*;
pub(super) fn frame(input: &mut impl BufRead) -> Result<Value> {
    let mut len = None;
    let mut remaining = 16 * 1024;
    use std::io::Read;
    loop {
        let mut s = String::new();
        let n = input.by_ref().take(remaining).read_line(&mut s)?;
        ensure!(n > 0, Failure::Disconnected("server closed stdout"));
        remaining -= n as u64;
        ensure!(remaining > 0, "oversize LSP header");
        if s.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = s.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = Some(v.trim().parse::<usize>()?)
        }
    }
    let n = len.context("missing Content-Length")?;
    ensure!(n <= 64 * 1024 * 1024, "oversize LSP response");
    let mut bytes = vec![0; n];
    input.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
