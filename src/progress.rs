//! Human diagnostics stay on stderr. Editors opt into a versioned stdout stream.
use super::*;

impl Args {
    pub(crate) fn progress(&self, event: &'static str, message: &str, mut fields: Value) {
        if self.follow_session
            || self.json
            || self.detach
            || !matches!(self.mode, Mode::Start | Mode::Index)
        {
            return;
        }
        if self.events {
            fields["version"] = json!(1);
            fields["event"] = json!(event);
            println!("{fields}");
        } else {
            eprintln!("[Codegraph] {message}");
        }
    }

    pub(crate) fn indexed(&self, update: bool, updated: Option<usize>, partial: bool) {
        let event = match (update, partial) {
            (_, true) => "index.partial",
            (true, false) => "index.updated",
            _ => "index.completed",
        };
        let message = if partial {
            "Indexing incomplete. Check server setup and index --status".into()
        } else if update {
            format!(
                "Index updated (files reprocessed: {})",
                updated.unwrap_or_default()
            )
        } else {
            "Indexing complete".into()
        };
        let mut fields = json!({});
        if let Some(n) = updated {
            fields["updated"] = json!(n);
        }
        self.progress(event, &message, fields);
    }

    pub(crate) fn watching(&self) {
        let lifetime = if self.watch {
            "process"
        } else if session::terminal_session().is_some() {
            "terminal"
        } else {
            "idle"
        };
        self.progress(
            "watch.started",
            &format!("Watch mode active ({lifetime})"),
            json!({"lifetime":lifetime}),
        );
    }
}
