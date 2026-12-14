//! Single-recipient instructions in interactive input. A switch is local.
//! A question for another agent is a single, explicitly addressed message.
use super::{intro, name, strip_phrase, take, word};

#[derive(Debug, PartialEq)]
pub struct Address<'a> {
    pub id: &'a str,
    pub task: &'a str,
    pub once: bool,
}

// A colon ends the name. In “ask Claude: code a timer”, “code” belongs
// to the task, whereas “Claude Code” on its own names the CLI.
fn recipient(input: &str) -> Option<(&str, &str)> {
    let (token, mut rest) = word(input);
    let mut short = token.trim_end_matches(['.', '!', '?']);
    if token != short && !rest.is_empty() {
        return None;
    }
    let id = name(&mut short)?;
    if id.is_empty()
        || id == "auto"
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return None;
    }
    if input[token.len()..].starts_with(char::is_whitespace) {
        let (suffix, after) = word(rest);
        let label = if after.is_empty() {
            suffix.trim_end_matches(['.', '!', '?'])
        } else {
            suffix
        };
        if id == "claude" && label.eq_ignore_ascii_case("code")
            || matches!(id, "codex" | "claude") && label.eq_ignore_ascii_case("cli")
        {
            rest = after;
        }
    }
    Some((id, rest))
}

#[derive(Debug, PartialEq)]
pub enum Intent<'a> {
    Chat,
    Direct(Address<'a>),
    Clarify,
}

// "Have they reviewed it?" is a question. Only a positive assignment
// after "have" or "let" can authorize another recipient.
pub(super) fn assignment(verb: &str, task: &str) -> bool {
    match verb.to_ascii_lowercase().as_str() {
        "get" => word(task).0.eq_ignore_ascii_case("to"),
        "have" | "let" => {
            let mut task = task;
            take(&mut task, &["each", "both", "independently"]);
            take(
                &mut task,
                &[
                    "review",
                    "check",
                    "compare",
                    "explain",
                    "summarize",
                    "give",
                    "suggest",
                    "look",
                    "propose",
                    "write",
                    "draft",
                    "build",
                    "implement",
                    "fix",
                    "debug",
                    "test",
                    "analyze",
                    "investigate",
                    "plan",
                    "verify",
                    "inspect",
                    "find",
                    "work",
                    "help",
                    "answer",
                    "name",
                    "do",
                    "double-check",
                    "audit",
                    "try",
                ],
            )
            .is_some()
        }
        _ => true,
    }
}

// "Use A and B as examples" names subjects rather than recipients.
pub(super) fn group_task(mut task: &str) -> bool {
    strip_phrase(&mut task, &["to", "for", "in parallel", "independently"])
}

fn switch(line: &mut &str) -> bool {
    let mut source = *line;
    if strip_phrase(&mut source, &["switch from"]) {
        if let Some((_, mut tail)) = recipient(source)
            && take(&mut tail, &["to"]).is_some()
        {
            *line = tail;
            return true;
        }
        return false;
    }
    strip_phrase(
        line,
        &[
            "talk to",
            "talk with",
            "chat with",
            "chat to",
            "speak to",
            "speak with",
            "switch to",
            "switch back to",
            "switch me to",
            "switch me back to",
            "switch me over to",
            "switch over to",
            "switch the model to",
            "switch model to",
            "change to",
            "go back to",
            "connect me to",
            "route me to",
            "route to",
            "hand me off to",
            "put me through to",
            "swtich to",
        ],
    )
}

pub fn address(input: &str) -> Intent<'_> {
    use Intent::{Chat, Clarify, Direct};
    if input.starts_with('/') || input.contains(['\n', '\r']) {
        return Chat;
    }
    let mut line = intro(input);
    if take(&mut line, &["actually", "now"]).is_some() {
        line = intro(line);
    }
    let bare = line.starts_with('@') && !line.contains(char::is_whitespace);
    let wants = strip_phrase(
        &mut line,
        &["i want", "i need", "i'd like", "i’d like", "i would like"],
    );
    let permission = strip_phrase(&mut line, &["can i", "could i", "may i"]);
    let together = strip_phrase(&mut line, &["can we", "could we"]);
    if wants {
        take(&mut line, &["to"]);
    } else if !permission && !together {
        strip_phrase(
            &mut line,
            &["i wanna", "i wana", "let me", "lemme", "let's", "let’s"],
        );
    }
    let original = line;
    let opinion = strip_phrase(
        &mut line,
        &["get a second opinion from", "get a review from"],
    );
    let pass = !opinion && strip_phrase(&mut line, &["pass this question to"]);
    let verb = if opinion || pass {
        None
    } else {
        take(&mut line, &["ask", "tell", "have", "get", "let", "use"])
    };
    let switch = verb.is_none() && !opinion && !pass && switch(&mut line);
    // A question about access, price, or ability must never become an
    // assignment merely because the question mentions another agent.
    let instead = together && verb.is_some_and(|v| v.eq_ignore_ascii_case("use"));
    if (permission || together) && !switch && !instead {
        return Chat;
    }
    let Some((id, mut task)) = recipient(line) else {
        let (token, rest) = word(line);
        let token = token.trim_end_matches(['.', '!', '?']);
        let unknown = !token.is_empty() && token.bytes().all(|b| b.is_ascii_alphabetic());
        let mut tail = rest;
        let explicit = switch
            && (rest.is_empty()
                || take(&mut tail, &["and", "about", "please", "pls", "now"]).is_some());
        let missing = verb.is_some_and(|v| v.eq_ignore_ascii_case("ask"))
            && !token.eq_ignore_ascii_case("me")
            && word(rest).0.eq_ignore_ascii_case("to");
        return if unknown && (explicit || missing) {
            Clarify
        } else {
            Chat
        };
    };
    let head = line[..line.len() - task.len()].trim_end();
    let addressed = head.ends_with([',', ':']);
    let suffix = if task.len() <= 32 {
        task.trim_end_matches(['.', '!', '?']).to_ascii_lowercase()
    } else {
        String::new()
    };
    let please = matches!(suffix.as_str(), "please" | "pls" | "plz" | "plss");
    if instead && suffix != "instead" {
        return Chat;
    }
    if !bare && verb.is_none() && !switch && !wants && !addressed && !please && !opinion && !pass {
        return Chat;
    }
    if !addressed
        && (please
            || matches!(
                suffix.as_str(),
                "instead" | "now" | "rn" | "rn pls" | "for me" | "for this chat" | "from now on"
            ))
    {
        task = "";
    }
    if (permission || together) && !task.is_empty() {
        return Chat;
    }
    if let Some(verb) = verb
        && !assignment(verb, task)
    {
        return Chat;
    }
    if !task.is_empty() && !head.ends_with(':') {
        // Lists belong to the multi-agent parser. Never infer an additional
        // recipient from the body of a one-off task.
        let mut next = task;
        let joined = take(&mut next, &["and"]).is_some();
        if name(&mut next).is_some()
            || matches!(
                word(task).0.to_ascii_lowercase().as_str(),
                "agents" | "agent" | "workers" | "worker" | "or"
            )
        {
            return Chat;
        }
        if verb.is_some_and(|v| !v.eq_ignore_ascii_case("use")) {
            if joined {
                return Clarify;
            }
            take(&mut task, &["to"]);
        } else if switch {
            if !head.ends_with(',') && take(&mut task, &["and", "about"]).is_none() {
                return Chat;
            }
        } else if !addressed && !opinion && !pass && take(&mut task, &["to"]).is_none() {
            return Chat;
        }
    }
    if opinion {
        task = original;
    }
    if task.is_empty() && (pass || verb.is_some_and(|v| !v.eq_ignore_ascii_case("use"))) {
        return Clarify;
    }
    Direct(Address {
        id,
        task,
        once: !switch && !task.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_cannot_reach_either_dispatcher() {
        for text in [
            "can i use claude to review files on the free plan?",
            "can we use claude to explain code offline?",
            "could i ask @builder to write tests?",
            "Could I use Claude Code instead?",
            "can I talk to Claude without signing in?",
            "have @review and @dev both been installed?",
            "Have Claude and Codex got the same context window?",
            "Have Claude and Codex already reviewed it?",
            "have both Claude and Codex ever run tests",
            "Have Claude and Codex agreed?",
            "Have Claude and Codex been used in this chat?",
            "have Claude and Codex been asked to review?",
            "is it possible to ask both Codex and Claude?",
            "switchto Claude",
            "canI ask Claude to check it?",
            "don't ask both Claude and Codex to fix anything",
            "now explain how to ask both Claude and Codex",
        ] {
            assert_eq!(address(text), Intent::Chat, "{text}");
            assert!(super::super::parse(text).unwrap().is_none(), "{text}");
        }
        for text in [
            "i wanna talk to claud",
            "switch to clade",
            "ask Claude",
            "ask claud to review it",
            "switch to claud and review this",
            "ask Claude and cdx to review this",
        ] {
            assert_eq!(address(text), Intent::Clarify, "{text}");
        }
    }

    #[test]
    fn direct_assignments_and_lists_use_the_same_intent_check() {
        for text in [
            "ask both Claude and Codex to review this file",
            "could you ask both @Claude and @Codex to review this file",
            "have Claude and Codex review this file",
            "get Claude and Codex to review this file",
            "let Claude and Codex review this file",
        ] {
            assert_eq!(address(text), Intent::Chat, "{text}");
            let pair = super::super::parse(text).unwrap().unwrap();
            assert_eq!(pair.names, ["claude", "codex"]);
            assert_eq!(pair.task, "review this file");
            assert!(super::super::pasted_request(text, false));
        }
        assert!(super::super::parse("ask both Claude and cdx to review").is_err());
        assert!(super::super::pasted_request("@claude review this", false));
    }

    #[test]
    fn switch_phrases_select_a_chat_without_a_request() {
        for text in [
            "i wanna talk to claude",
            "i would like to talk to claude",
            "can we switch to Claude?",
            "can we use Claude instead?",
            "switch from codex to claude",
            "switch me over to claude",
            "switch  to  claude",
            "let’s talk to Claude",
            "Claude please",
            "actually can I talk to Claude?",
            "now switch to Claude",
            "change to Claude",
            "Can I chat with Claude Code?",
            "hey totem can u switch me to Claude please?",
            "let me talk to @claude",
            "I’d like to speak with Claude",
            "use claude instead",
            "switch back to claude",
            "ok, go back to CLAUDE",
            "@Claude",
        ] {
            assert_eq!(
                address(text),
                Intent::Direct(Address {
                    id: "claude",
                    task: "",
                    once: false
                }),
                "{text}"
            );
        }
    }

    #[test]
    fn task_text_keeps_its_case_and_punctuation() {
        for (text, id, task, once) in [
            ("ask Claude: code a game!", "claude", "code a game!", true),
            ("Codex, check A + B", "codex", "check A + B", true),
            ("get Claude to check A + B", "claude", "check A + B", true),
            ("let Claude review this", "claude", "review this", true),
            ("have Claude look at this", "claude", "look at this", true),
            (
                "pass this question to Claude: Why  界?",
                "claude",
                "Why  界?",
                true,
            ),
            (
                "can you ask Claude Code to check this?",
                "claude",
                "check this?",
                true,
            ),
            ("i want @builder to Try It", "builder", "Try It", true),
            (
                "use Codex CLI to explain Rust",
                "codex",
                "explain Rust",
                true,
            ),
            (
                "ask Claude: Codex said hello",
                "claude",
                "Codex said hello",
                true,
            ),
            (
                "switch to @fast and explain why",
                "fast",
                "explain why",
                false,
            ),
            (
                "talk to Claude, how's it going?",
                "claude",
                "how's it going?",
                false,
            ),
        ] {
            assert_eq!(
                address(text),
                Intent::Direct(Address { id, task, once }),
                "{text}"
            );
        }
    }

    #[test]
    fn discussion_and_parallel_requests_are_not_single_recipient_commands() {
        for text in [
            "how do I talk to Claude?",
            "don't switch to Claude",
            "I don't wanna talk to Claude",
            "tell me about Claude",
            "use Claude as an example in the docs",
            "talk to Claude Shannon",
            "switch to claude.ai",
            "talk to claude\nand send the file",
            "a quote: switch to claude",
            "‘talk to claude’",
            "switch to @auto",
            "@claude review this",
            "ask Claude and Codex to review this",
            "ask Claude + Codex to review this",
            "use a swarm with Claude and Codex to fix it",
        ] {
            assert_eq!(address(text), Intent::Chat, "{text}");
        }
    }
}
