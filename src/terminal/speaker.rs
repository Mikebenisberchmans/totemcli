//! Speaker identity comes from the selected worker, never from its response.
use crate::{
    Session,
    native::Adapter,
    provider::{clean, connection::PROVIDERS},
};
use totemcli::fit;
use unicode_width::UnicodeWidthStr;

pub(crate) struct Speaker {
    pub provider: &'static str,
    pub model: String,
}

impl Speaker {
    pub fn new(session: &Session, target: &str) -> Self {
        let member = target
            .strip_prefix('@')
            .and_then(|name| session.provider.pool.get(name));
        let (base, model) = member
            .map(|m| (m.spec.base.as_str(), m.spec.model.as_str()))
            .unwrap_or((&session.provider.base, target));
        let adapter = if member.is_none() || base.is_empty() {
            Adapter::from_model(model)
        } else {
            None
        };
        let provider = match adapter {
            Some(Adapter::Codex) => "Codex",
            Some(Adapter::Claude) => "Claude",
            None => PROVIDERS
                .iter()
                .find(|(_, _, url)| *url == base)
                .map_or_else(
                    || {
                        if crate::provider::pool::local(base) {
                            "Local"
                        } else {
                            "API"
                        }
                    },
                    |(_, name, _)| *name,
                ),
        };
        let model = adapter
            .and_then(|a| model.strip_prefix(a.id()))
            .map_or(model, |id| id.trim_start_matches(':'));
        Self {
            provider,
            model: clean(model).into_owned(),
        }
    }

    // Clip before styling so a narrow window never cuts a terminal escape.
    pub fn heading(&self, id: &str, number: Option<usize>, width: usize) -> String {
        let marker = number.map(|n| n.to_string()).unwrap_or_else(|| "●".into());
        let name = if matches!(self.provider, "Local" | "API") && !self.model.is_empty() {
            self.model.as_str()
        } else {
            self.provider
        };
        let mut detail = if !id.is_empty() && !name.eq_ignore_ascii_case(id) {
            format!("@{}", clean(id))
        } else {
            String::new()
        };
        if !self.model.is_empty() && name != self.model && (detail.is_empty() || number.is_some()) {
            if !detail.is_empty() {
                detail.push_str("  ");
            }
            detail.push_str(&self.model);
        }
        let room = width.saturating_sub(2);
        let name = fit(
            name,
            if detail.is_empty() {
                room
            } else {
                room.min(28)
            },
        );
        let accent = if number.is_some() {
            "\x1b[2m"
        } else {
            "\x1b[38;5;78m"
        };
        let mut title = format!("{accent}{marker}\x1b[0m \x1b[1m{name}\x1b[0m");
        let remaining = room.saturating_sub(name.width() + 2);
        if !detail.is_empty() && remaining >= 4 {
            title.push_str(&format!("  \x1b[2m{}\x1b[0m", fit(&detail, remaining)));
        }
        title
    }
}
