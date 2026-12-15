//! Interpret direct user phrasing without ever examining worker replies.
use crate::summon;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum Work {
    Chat,
    Build,
    Review,
}

impl Work {
    pub fn resolve(
        task: &str,
        tokens: usize,
        follow: Intent,
        previous: Option<Work>,
        writing: bool,
    ) -> Self {
        match follow {
            _ if writing => Self::Build,
            Intent::Continue if let Some(work) = previous => work,
            Intent::Revise => Self::Build,
            Intent::Review => Self::Review,
            _ => Self::classify(task, tokens),
        }
    }

    pub fn classify(task: &str, tokens: usize) -> Self {
        let lower = task.to_ascii_lowercase();
        let mut build = tokens > 4000 || task.len() > 600;
        for word in lower.split(|c: char| !c.is_alphanumeric() && c != '-') {
            match word {
                "review" | "reviewer" | "audit" | "regression" | "critique" => return Self::Review,
                "implement" | "build" | "design" | "refactor" | "debug" | "repair"
                | "migration" | "multi-file" | "architecture" | "fix" => build = true,
                _ => (),
            }
        }
        if build { Self::Build } else { Self::Chat }
    }

    pub fn role(self) -> &'static str {
        match self {
            Self::Chat => "fast",
            Self::Build => "build",
            Self::Review => "review",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Intent {
    Continue,
    Review,
    Revise,
    Other,
}

// Whole utterances only. A mention in quoted text, code or a new request
// must never bypass the router. This only chooses a worker, never a tool.
pub(crate) fn intent(task: &str) -> Intent {
    use Intent::*;
    if task.len() > 160 || task.contains(['\r', '\n', '`', '@', '"']) {
        return Other;
    }
    let lower = task.replace('’', "'").to_ascii_lowercase();
    let words = summon::intro(&lower)
        .trim_end_matches(['.', '!', '?', ' '])
        .split_whitespace()
        .map(|w| w.trim_end_matches(','))
        .collect::<smallvec::SmallVec<[&str; 12]>>();
    let mut line = words.as_slice();
    // Consume only conversational fillers. In particular, don't drop negation
    // or grab a verb out of the middle of a question.
    loop {
        line = match line {
            [
                "yes" | "yeah" | "yep" | "sure" | "cool" | "ok" | "okay" | "please" | "pls" | "now"
                | "just" | "then" | "let's" | "lets",
                rest @ ..,
            ] => rest,
            ["can" | "could" | "would", "you" | "u", rest @ ..] => rest,
            [rest @ .., "please" | "pls" | "plz" | "thanks"] => rest,
            [rest @ .., "then"] if rest != ["and"] => rest,
            _ => break,
        };
    }
    match line {
        ["continue" | "proceed" | "resume" | "retry", rest @ ..]
        | ["go", "on" | "ahead", rest @ ..]
        | ["keep", "going" | "working", rest @ ..]
        | ["carry", "on", rest @ ..]
            if matches!(
                rest,
                [] | ["it" | "that" | "this"]
                    | ["on" | "with", "it" | "that" | "this"]
                    | ["working", "on", "it" | "that" | "this"]
                    | ["doing", "it" | "that" | "this"]
                    | ["and", "do", "it" | "that"]
                    | ["until", "done"]
                    | ["until", "it's", "done"]
                    | ["from", "there"]
                    | ["where", "you", "left", "off"]
            ) =>
        {
            Continue
        }
        ["finish" | "do" | "explain", "it" | "that" | "this"]
        | ["finish", "it" | "this" | "that", "up"]
        | ["finish", "what", "you", "started"]
        | ["do" | "finish", "the", "rest"]
        | ["get", "it" | "that" | "this", "done"]
        | ["do", "the", "next", "step"]
        | ["do", "it" | "that", "again"]
        | ["try", "again"]
        | ["tell", "me", "more"]
        | ["one", "more", "time"]
        | ["what" | "what's", "next"]
        | ["where", "were", "we"]
        | ["why"]
        | ["why", "though"]
        | ["and", "then"]
        | ["what", "about", "that"]
        | ["same", "thing"]
        | ["pick", "up", "where", "you", "left", "off"]
        | ["keep", "it", "going"]
        | ["go", "for", "it"] => Continue,
        ["review", "it" | "this" | "that"]
        | [
            "review",
            "the" | "your" | "that",
            "changes" | "work" | "patch" | "diff" | "change",
        ]
        | [
            "review",
            "what",
            "you",
            "just",
            "changed" | "built" | "did" | "wrote",
        ]
        | ["review", "what", "you", "built" | "did" | "wrote"]
        | ["get", "a", "second", "opinion"]
        | [
            "have" | "get",
            "a",
            "reviewer",
            "look",
            "at",
            "it" | "that" | "this",
        ]
        | ["double", "check", "it"]
        | [
            "get",
            "another",
            "pair",
            "of",
            "eyes",
            "on",
            "it" | "this" | "that",
        ] => Review,
        ["fix", "it" | "that" | "this" | "these" | "those"]
        | ["fix", "those" | "the" | "these", "issues"]
        | ["address" | "apply", "that" | "the", "feedback"]
        | ["make", "those" | "the", "changes" | "fixes"]
        | ["address", "the", "review", "comments"]
        | ["fix", "the", "edge", "case"] => Revise,
        _ => Other,
    }
}

// A short question often names its subject without restating the job.
// Compare user text locally only. No indexes, embeddings or extra inference.
pub(super) fn related_task(task: &str, previous: &str) -> bool {
    if previous.is_empty() || task.len() > 240 || task.contains(['\n', '\r', '`', '"']) {
        return false;
    }
    let lower = task.replace('’', "'").to_ascii_lowercase();
    if [
        "how do i ask",
        "how do you say",
        "how to say",
        "new topic",
        "unrelated",
        "switch topics",
        "different project",
        "do not ",
        "don't ",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return false;
    }
    let split = |c: char| !c.is_alphanumeric() && c != '_';
    task.split(split)
        .filter(|word| (6..=48).contains(&word.len()))
        .any(|word| {
            !matches!(
                word.to_ascii_lowercase().as_str(),
                "change"
                    | "changes"
                    | "create"
                    | "explain"
                    | "implement"
                    | "please"
                    | "review"
                    | "should"
                    | "summarize"
                    | "continue"
                    | "project"
                    | "example"
                    | "function"
                    | "question"
                    | "earlier"
                    | "another"
            ) && previous
                .split(split)
                .any(|old| old.eq_ignore_ascii_case(word))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversational_requests_are_complete_instructions() {
        for task in [
            "Continue please!",
            "sure, could you   carry on with this?",
            "let’s keep going until it’s done",
            "and then?",
            "ok do it then",
        ] {
            assert_eq!(intent(task), Intent::Continue, "{task}");
        }
        assert_eq!(intent("please review what you just wrote"), Intent::Review);
        assert_eq!(intent("yeah fix those issues"), Intent::Revise);
    }

    #[test]
    fn mentions_and_negations_are_not_continuations() {
        for task in [
            "don’t continue",
            "could you not do that",
            "how do i ask you to retry?",
            "what does \"go on\" mean?",
            "do that\nnow",
            "keep going @another",
            "do it in a different project",
            "explain this algorithm",
        ] {
            assert_eq!(intent(task), Intent::Other, "{task}");
        }
        let previous = "implement checkout";
        assert!(!related_task("don’t touch checkout", previous));
        assert!(!related_task("unrelated question about checkout", previous));
        assert!(related_task("what happens at CHECKOUT?", previous));
    }
}
