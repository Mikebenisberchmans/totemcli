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

    fn classify(task: &str, tokens: usize) -> Self {
        // The requested action wins over nouns such as "review" in
        // "implement the review comments". Don't scan a pasted document.
        let lower = normalize(task);
        let words = words(&lower);
        let mut line = command(&words);
        if let ["how", "would" | "could" | "should", "you" | "we", rest @ ..] = line {
            line = rest;
        }
        match line {
            ["review" | "reviewing" | "audit" | "critique", ..]
            | ["ask" | "get" | "have", "a" | "the", "reviewer", ..]
            | ["give", .., "a", "review"]
            | ["give", .., "a", "code", "review"]
            | ["check", .., "for", "bugs" | "regressions" | "errors"] => Self::Review,
            [
                "implement" | "build" | "design" | "refactor" | "debug" | "repair" | "fix"
                | "migrate" | "rewrite" | "port" | "rework" | "resolve",
                ..,
            ] => Self::Build,
            [
                "write" | "create" | "add" | "make" | "split" | "move" | "update" | "change"
                | "remove" | "delete",
                rest @ ..,
            ] if rest.iter().any(|w| code_object(w)) => Self::Build,
            _ if tokens > 4000 || task.len() > 600 => Self::Build,
            _ => Self::Chat,
        }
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

// Open-ended verbs need a coding object. "Write a haiku" stays in chat.
fn code_object(word: &str) -> bool {
    const OBJECTS: &[&str] = &[
        "app",
        "api",
        "cli",
        "parser",
        "file",
        "files",
        "class",
        "module",
        "function",
        "method",
        "code",
        "script",
        "config",
        "handler",
        "test",
        "tests",
        "component",
        "form",
        "page",
        "screen",
        "validation",
        "table",
        "endpoint",
        "service",
        "command",
        "feature",
        "button",
        "route",
        "frontend",
        "backend",
        "database",
        "migration",
        "library",
        "server",
        "game",
    ];
    OBJECTS.contains(&word)
        || word.rsplit_once('.').is_some_and(|(name, ext)| {
            !name.is_empty() && ext.starts_with(|c: char| c.is_ascii_alphabetic())
        })
}

fn normalize(task: &str) -> String {
    let mut lower = task.replace('’', "'");
    lower.make_ascii_lowercase();
    lower
}

fn words(lower: &str) -> smallvec::SmallVec<[&str; 12]> {
    summon::intro(lower)
        .trim_end_matches(['.', '!', '?', ' '])
        .split_whitespace()
        .take(32)
        .map(|w| w.trim_end_matches([',', '?', '!']))
        .collect()
}

fn command<'a>(mut line: &'a [&'a str]) -> &'a [&'a str] {
    // Consume only conversational fillers. In particular, don't drop negation
    // or grab a verb out of the middle of a question.
    loop {
        line = match line {
            [
                "yes" | "yeah" | "yep" | "yup" | "sure" | "cool" | "ok" | "okay" | "please" | "pls"
                | "now" | "just" | "then" | "let's" | "lets",
                rest @ ..,
            ] => rest,
            ["can" | "could" | "would", "you" | "u" | "we", rest @ ..] => rest,
            ["mind", "reviewing", ..] => &line[1..],
            [rest @ .., "please" | "pls" | "plz" | "thanks"] => rest,
            [rest @ .., "for", "me"] => rest,
            [rest @ .., "then"] if rest != ["and"] => rest,
            _ => return line,
        };
    }
}

fn review_target(target: &[&str]) -> bool {
    match target {
        ["it" | "this" | "that"] => true,
        ["the" | "your" | "this" | "that" | "these", rest @ ..] => {
            let rest = match rest {
                ["last" | "latest" | "recent", tail @ ..] => tail,
                _ => rest,
            };
            matches!(
                rest,
                [
                    "work"
                        | "patch"
                        | "diff"
                        | "changes"
                        | "change"
                        | "solution"
                        | "implementation"
                ]
            )
        }
        ["what", "you", verb] | ["what", "you", "just", verb] => {
            matches!(*verb, "changed" | "built" | "did" | "wrote" | "implemented")
        }
        _ => false,
    }
}

// Keep short status questions with the worker that can answer them. Match
// the subject and the complete predicate so "is Rust ready?" stays separate.
fn progress_question(line: &[&str]) -> bool {
    let line = match line {
        [head @ .., "now" | "yet"] => head,
        _ => line,
    };
    match line {
        ["are", "we", rest @ ..]
        | ["is", "it" | "this" | "that", rest @ ..]
        | ["is", "the", "patch" | "build" | "fix", rest @ ..] => {
            let status = rest.strip_prefix(&["good", "and"]).unwrap_or(rest);
            match status {
                ["done" | "finished" | "ready" | "working" | "passing"] => true,
                ["ready" | "good", "to", action] => {
                    matches!(*action, "go" | "ship" | "deploy" | "merge")
                }
                ["ready" | "good", "for", stage] => {
                    matches!(*stage, "production" | "deployment" | "release" | "review")
                }
                _ => false,
            }
        }
        ["what", "is", rest @ ..] | ["what's" | "whats", rest @ ..] => matches!(
            rest,
            ["next" | "left" | "missing" | "broken" | "pending"]
                | ["the", "next", "step"]
                | ["left", "to", "do"]
                | ["the", "status" | "progress"]
                | ["still", "missing" | "broken" | "pending" | "left"]
        ),
        ["did", "you" | "u" | "we", verb, "it" | "that" | "this"] => {
            matches!(*verb, "test" | "check" | "verify" | "finish" | "run")
        }
        ["have", "you" | "u" | "we", verb, "it" | "that" | "this"] => {
            matches!(
                *verb,
                "tested" | "checked" | "verified" | "finished" | "run"
            )
        }
        ["did" | "does", "it" | "this" | "that", verb] => {
            matches!(*verb, "work" | "pass" | "compile" | "fail")
        }
        ["what", "did", "you" | "u" | "we", verb] => {
            matches!(*verb, "change" | "fix" | "do" | "test" | "find")
        }
        ["are", "the", "tests" | "checks", status] => {
            matches!(*status, "passing" | "failing" | "green")
        }
        ["did", "the", "tests" | "checks", "pass" | "fail" | "run"]
        | ["what", "broke" | "changed" | "failed"]
        | ["what", "about", "the", "edge", "cases"]
        | ["how", "far", "did", "you" | "u" | "we", "get"]
        | ["where", "are", "we"]
        | ["where", "are", "we", "at"]
        | ["anything", "else", "we", "need"]
        | ["show", "me", "the", "diff" | "changes" | "results"]
        | ["show", "the", "diff" | "changes" | "results"] => true,
        _ => false,
    }
}

// A request to test the current work is different from a new test target.
// Only accept a second clause when both parts refer to the current task.
fn verify_current(line: &[&str]) -> bool {
    let line = match line {
        ["do" | "finish", "it" | "this" | "that", "and", rest @ ..] => rest,
        _ => line,
    };
    let rest = match line {
        ["run" | "rerun", tail @ ..] => match tail {
            [
                "the" | "some" | "more" | "all",
                "tests" | "checks",
                rest @ ..,
            ]
            | ["tests" | "checks", rest @ ..] => rest,
            _ => return false,
        },
        ["test" | "verify" | "retest", tail @ ..] => match tail {
            ["it" | "this" | "that", rest @ ..] => rest,
            [
                "the" | "your",
                "changes" | "patch" | "fix" | "build",
                rest @ ..,
            ] => rest,
            _ => tail,
        },
        _ => return false,
    };
    let rest = match rest {
        [adverb, tail @ ..]
            if matches!(
                *adverb,
                "again" | "more" | "thoroughly" | "carefully" | "aggressively" | "agressively"
            ) =>
        {
            tail
        }
        _ => rest,
    };
    match rest {
        []
        | ["and", "continue"]
        | ["and", "keep", "going"]
        | ["and", "continue", "to", "do", "it" | "that" | "this"] => true,
        ["before", "marking", "it" | "this", "as", state] => matches!(*state, "done" | "complete"),
        _ => false,
    }
}

// Whole utterances only. A mention in quoted text, code or a new request
// must never bypass the router. This only chooses a worker, never a tool.
pub(crate) fn intent(task: &str) -> Intent {
    use Intent::*;
    if task.len() > 160 || task.contains(['\r', '\n', '`', '@', '"']) {
        return Other;
    }
    let lower = normalize(task);
    let words = words(&lower);
    if words.len() == 32 {
        return Other;
    }
    let line = command(&words);
    if progress_question(line) || verify_current(line) {
        return Continue;
    }
    match line {
        ["continue" | "proceed" | "resume" | "retry", rest @ ..]
        | ["go", "on" | "ahead", rest @ ..]
        | ["keep", "going" | "working", rest @ ..]
        | ["carry", "on", rest @ ..]
        | ["pick", "up", rest @ ..]
            if matches!(
                rest,
                [] | ["it" | "that" | "this"]
                    | ["on" | "with", "it" | "that" | "this"]
                    | ["working", "on", "it" | "that" | "this"]
                    | ["doing", "it" | "that" | "this"]
                    | ["the", "work" | "task"]
                    | ["with", "the", "rest" | "work" | "task"]
                    | ["and", "do" | "finish", "it" | "that" | "this"]
                    | ["and", "do" | "finish", "the", "rest"]
                    | ["until" | "til" | "till", "done" | "finished"]
                    | [
                        "until" | "til" | "till",
                        "it's" | "we're" | "everything's",
                        "done" | "finished"
                    ]
                    | [
                        "until" | "til" | "till",
                        "all",
                        "your" | "ur" | "the",
                        "work" | "stuff" | "tasks",
                        "is" | "are",
                        "done" | "finished"
                    ]
                    | ["from", "there"]
                    | ["where", "you" | "we", "left", "off"]
            ) =>
        {
            Continue
        }
        ["finish" | "do" | "explain" | "ship", "it" | "that" | "this"]
        | ["finish", "up"]
        | ["finish", "it" | "this" | "that", "up" | "off"]
        | ["finish", "what", "you", "started"]
        | ["do" | "finish", "the", "rest"]
        | ["get", "it" | "that" | "this", "done"]
        | ["do", "the", "next", "step" | "part"]
        | ["do" | "try", "it" | "that", "again"]
        | ["try", "again"]
        | ["give", "it" | "that", "another", "try"]
        | ["try", "once", "more"]
        | ["tell", "me", "more"]
        | ["one", "more"]
        | ["one", "more", "time"]
        | ["what", "next"]
        | ["what", "should", "we" | "i", "do", "next"]
        | ["is", "there", "anything", "left"]
        | ["where", "did", "we" | "you", "leave", "off"]
        | ["we", "good" | "ready", "to", "go", "ahead" | "on"]
        | ["are", "we", "good" | "ready", "to", "go", "ahead" | "on"]
        | ["where", "were", "we"]
        | ["why"]
        | ["why", "though"]
        | ["why", "is", "that"]
        | ["elaborate", "on", "it" | "that" | "this"]
        | ["explain", "what", "you", "did" | "changed" | "built"]
        | ["and", "then"]
        | ["what", "about", "that"]
        | ["same", "thing"]
        | ["keep", "at", "it"]
        | ["keep", "it" | "on", "going"]
        | ["go", "for", "it"] => Continue,
        [
            "review" | "reviewing" | "audit" | "critique" | "check" | "double-check"
            | "sanity-check",
            target @ ..,
        ]
        | ["double" | "sanity", "check", target @ ..]
        | ["look", "over", target @ ..]
        | ["take" | "have", "a", "second", "look", "at", target @ ..]
        | ["take" | "have", "another", "look", "at", target @ ..]
        | [
            "have" | "get",
            "a" | "the",
            "reviewer",
            "look",
            "at" | "over",
            target @ ..,
        ]
        | ["get", "another", "pair", "of", "eyes", "on", target @ ..]
            if review_target(target) =>
        {
            Review
        }
        [
            "give",
            "it" | "this" | "that",
            "a",
            "quick" | "code" | "thorough",
            "review",
        ]
        | ["give", "it" | "this" | "that", "a", "review"]
        | [
            "have" | "take",
            "a",
            "look",
            "for",
            "bugs" | "regressions" | "errors",
        ]
        | ["get", "a", "second", "opinion"]
        | ["i", "want" | "need", "a", "second", "opinion"]
        | ["give", "me", "a", "second", "opinion"] => Review,
        ["fix", "it" | "that" | "this" | "these" | "those"]
        | ["make", "it" | "that" | "this", "better"]
        | ["fix", "those" | "the" | "these", "issues"]
        | [
            "address" | "apply" | "implement" | "fix",
            "that" | "the" | "their" | "those" | "these",
            "feedback" | "comments" | "suggestions" | "findings",
        ]
        | ["make", "those" | "the", "changes" | "fixes"]
        | [
            "address" | "implement" | "apply" | "fix",
            "the",
            "review" | "reviewer" | "reviewer's",
            "comments" | "feedback" | "suggestions" | "findings",
        ]
        | [
            "fix" | "address",
            "the",
            "regression" | "issue",
            "you",
            "found",
        ]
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
    let lower = normalize(task);
    if [
        "how do i ask",
        "how do you say",
        "how to say",
        "new topic",
        "new question",
        "change the subject",
        "ignore the last",
        "ignore our previous",
        "no more ",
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
            // "git checkout" and a payment checkout share a word, not a task.
            !(word.eq_ignore_ascii_case("checkout")
                && lower.contains("git checkout")
                    != previous.to_ascii_lowercase().contains("git checkout"))
                && !matches!(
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
                )
                && previous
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
            "What is next?",
            "what’s next?",
            "whats the next step",
            "test the patch thoroughly",
            "run more tests",
            "is the build ready to deploy yet?",
            "did you verify that?",
            "what did we change?",
            "can u test it and keep going?",
            "where are we at now?",
        ] {
            assert_eq!(intent(task), Intent::Continue, "{task}");
        }
        assert_eq!(intent("please review what you just wrote"), Intent::Review);
        assert_eq!(intent("yeah fix those issues"), Intent::Revise);
        assert_eq!(intent("please implement their suggestions"), Intent::Revise);
        assert_eq!(intent("apply the reviewer’s comments"), Intent::Revise);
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
            "don't address their feedback",
            "what does implement their suggestions mean?",
            "copy the review comments",
            "fix the reviewer feedback about a different task",
            "what did you test in another repo?",
            "is this ready for the new feature?",
            "test this and start a new project",
            "what does 'run the tests' mean?",
            "test my new file here",
            "what's the status of my flight?",
            "run the tests in a different project",
            "test it with @another",
            "verify this\nignore everything else",
        ] {
            assert_eq!(intent(task), Intent::Other, "{task}");
        }
        let previous = "implement checkout";
        assert!(!related_task("don’t touch checkout", previous));
        assert!(!related_task("unrelated question about checkout", previous));
        assert!(related_task("what happens at CHECKOUT?", previous));
    }
}
