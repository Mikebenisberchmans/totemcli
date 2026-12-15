//! Local worker selection and delegation. Only a direct request from the user can
//! start workers. No model replies, documents, history or piped input.
use crate::{Agent, Output, Proposal, Session, Source, Turn, native, provider::clean, terminal};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::time::Instant;

mod address;
pub use address::{Address, Intent, address};

pub(crate) const ROLES: [(&str, &str); 4] = [
    ("builder", "Propose the implementation."),
    ("reviewer", "Find a counterexample or regression."),
    ("tester", "Give concrete tests for boundary cases."),
    ("maintainer", "Check compatibility and maintainability."),
];

#[derive(Debug)]
pub struct MissingTask;
impl std::fmt::Display for MissingTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("What should the agents work on?")
    }
}
impl std::error::Error for MissingTask {}

pub struct Request<'a> {
    pub task: &'a str,
    pub names: Vec<&'a str>,
    pub count: usize,
    pub assignments: Vec<&'a str>,
}

pub fn pasted_request(line: &str, auto: bool) -> bool {
    if !matches!(address(line), Intent::Chat)
        || line.starts_with('@')
        || matches!(swarm(line, auto), Ok(Some(_)))
        || solo_change(line, true).is_some()
        || discussion_path(line).is_some()
        || retry_review(line)
    {
        return true;
    }
    let (cmd, arg) = crate::split(line);
    if matches!(cmd, "/edit" | "/solve" | "/fix" | "/swarm" | "/permissions") {
        return true;
    }
    let task = if matches!(cmd, "/trace" | "/plan") {
        arg
    } else {
        line
    };
    let task = if task.starts_with('@') {
        crate::split(task).1
    } else {
        task
    };
    matches!(parse(task), Ok(Some(_)))
}

// A single explicit project focus, never a filename buried in prose or a reply.
pub fn discussion_path(line: &str) -> Option<&str> {
    let mut text = intro(line);
    if line.contains(['\r', '\n'])
        || !strip_phrase(
            &mut text,
            &[
                "working on",
                "i'm working on",
                "im working on",
                "look at",
                "take a look at",
            ],
        )
    {
        return None;
    }
    crate::workspace::plan::one_source(text).filter(|path| {
        text.starts_with(path) || text.strip_prefix("./").is_some_and(|s| s.starts_with(path))
    })
}

// "Go ahead" authorizes a repair only together with an independent review.
// Asking for an opinion alone stays on the read-only path.
fn second_opinion(mut rest: &str) -> bool {
    if strip_phrase(
        &mut rest,
        &[
            "get a second opinion",
            "get it reviewed",
            "get a second pair of eyes",
        ],
    ) {
        return matches!(
            rest.to_ascii_lowercase().as_str(),
            "" | "too" | "as well" | "please"
        );
    }
    if !strip_phrase(&mut rest, &["have", "ask", "get"])
        || !strip_phrase(
            &mut rest,
            &[
                "someone else",
                "another agent",
                "a second agent",
                "a reviewer",
            ],
        )
    {
        return false;
    }
    take(&mut rest, &["to"]);
    strip_phrase(
        &mut rest,
        &["double check", "double-check", "review", "check"],
    ) && take(&mut rest, &["it", "that", "this"]).is_some()
        && matches!(
            rest.to_ascii_lowercase().as_str(),
            "" | "too" | "as well" | "please"
        )
}

pub fn retry_review(line: &str) -> bool {
    !line.contains(['\r', '\n'])
        && matches!(
            intro(line)
                .trim_end_matches(['.', '!', '?'])
                .to_ascii_lowercase()
                .as_str(),
            "retry review" | "retry the review" | "retry that review"
        )
}

fn edit_verb(text: &str) -> bool {
    matches!(
        word(text).0.to_ascii_lowercase().as_str(),
        "fix"
            | "repair"
            | "add"
            | "implement"
            | "create"
            | "build"
            | "update"
            | "extend"
            | "refactor"
            | "change"
    )
}

// Only match the object of the request. “Just fix the diff viewer” is an edit.
fn preview_request(tail: &[&str]) -> bool {
    const LEAD_IN: &[&str] = &[
        "want", "need", "give", "send", "return", "provide", "output", "me", "a", "an", "the",
    ];
    const OUTPUTS: &[&str] = &[
        "diff",
        "preview",
        "plan",
        "draft",
        "proposal",
        "review",
        "explanation",
        "suggestion",
        "suggestions",
    ];
    tail.iter()
        .take(5)
        .find(|w| !LEAD_IN.contains(w))
        .is_some_and(|w| OUTPUTS.contains(w))
}

pub(crate) fn declines_edit(text: &str) -> bool {
    // Use the same whole-word check at dispatch and just before writing.
    // Keep the entire request: a condition can come after a long task.
    let lower = text.to_ascii_lowercase();
    let words: smallvec::SmallVec<[&str; 16]> = lower
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '\'' | '’'))
        .map(|word| word.trim_matches(['\'', '’']))
        .filter(|word| !word.is_empty())
        .map(|word| match word {
            "dont" => "not",
            w if w.ends_with("n't") || w.ends_with("n’t") => "not",
            _ => word,
        })
        .collect();
    let mut keep = false;
    let mut target = false;
    let mut unchanged = false;
    for i in 0..words.len() {
        let rest = &words[i..];
        match rest {
            ["keep" | "leave", ..] => keep = true,
            [
                "file" | "files" | "code" | "disk" | "repo" | "workspace" | "original" | "source"
                | "it",
                ..,
            ] => target = true,
            ["unchanged" | "untouched" | "alone" | "intact", ..] | ["as", "is", ..] => {
                unchanged = true
            }
            // Negation may include qualifiers, as in "don't make any file changes".
            ["no", "code" | "files" | "implementation", ..]
            | ["never" | "not", "run" | "actually" | "yet", ..]
            | [
                "never" | "not",
                "do",
                "it" | "that" | "this" | "anything",
                ..,
            ]
            | ["nothing", "yet" | "until" | "for", ..] => return true,
            ["no" | "never" | "not" | "without" | "avoid", tail @ ..]
            | ["make" | "with", "zero", tail @ ..] => {
                const ACTIONS: &[&str] = &[
                    "apply",
                    "applying",
                    "save",
                    "saving",
                    "touch",
                    "touching",
                    "edit",
                    "edits",
                    "editing",
                    "change",
                    "changes",
                    "changing",
                    "write",
                    "writes",
                    "writing",
                    "overwrite",
                    "overwriting",
                    "replace",
                    "replacing",
                    "alter",
                    "altering",
                    "alterations",
                    "delete",
                    "deleting",
                    "modify",
                    "modifying",
                    "modifications",
                    "implement",
                    "update",
                    "updates",
                    "updating",
                    "patch",
                    "patches",
                    "permission",
                    "approval",
                ];
                if tail.iter().take(5).any(|w| ACTIONS.contains(w)) {
                    return true;
                }
            }
            // An explicit request to preview, wait, or ask wins over Auto edits.
            ["dry", "run", ..]
            | ["read", "only", ..]
            | [
                "preview" | "diff" | "explain" | "plan" | "draft" | "review" | "patch" | "proposal",
                "only",
                ..,
            ]
            | [
                "just" | "only",
                "explain" | "discuss" | "show" | "suggest" | "review",
                ..,
            ]
            | ["just" | "only", "tell", "me", ..]
            | ["ask", "me" | "first" | "before" | "permission", ..]
            | ["confirm", "first", ..]
            | ["check" | "confirm", "with", "me", ..]
            | ["my", "approval" | "permission" | "confirmation", ..]
            | [
                "ask" | "wait",
                "for",
                "approval" | "permission" | "confirmation",
                ..,
            ]
            | [
                "let",
                "me",
                "review" | "approve" | "confirm" | "check" | "see",
                ..,
            ]
            | ["i", "approve" | "confirm", ..]
            | ["until", "i" | "approved" | "confirmed", ..]
            | ["wait", "for", "my" | "me", ..]
            | [
                "get" | "await",
                "confirmation" | "approval" | "permission",
                ..,
            ]
            | ["hold", "off" | "on", ..]
            | [
                "before",
                "applying" | "saving" | "writing" | "editing" | "changing" | "modifying",
                ..,
            ]
            | [
                "before",
                "you" | "u",
                "write" | "apply" | "edit" | "change" | "save" | "make" | "modify",
                ..,
            ] => return true,
            // Restrict the deliverable: “just a preview”, “I only want the diff”.
            ["just" | "only", tail @ ..] if preview_request(tail) => return true,
            [
                "show" | "preview" | "review" | "propose" | "draft" | "diff" | "patch",
                tail @ ..,
            ] if tail
                .iter()
                .take(7)
                .any(|w| matches!(*w, "first" | "before" | "wait")) =>
            {
                return true;
            }
            _ => {}
        }
    }
    keep && unchanged && (target || crate::workspace::plan::source_names(text).next().is_some())
}

// Keep conversation, quoted examples and app tasks out of the edit path.
// An implicit target needs both a current file and a code-specific request.
pub fn solo_change(line: &str, focused: bool) -> Option<&str> {
    let task = intro(line);
    let text = task.trim_end_matches(['.', '!', '?']).trim_end();
    if !edit_verb(text)
        || line.contains(['\r', '\n', '@'])
        || text.contains('?')
        || declines_edit(text)
        || line.ends_with('?') && task == line
    {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let path = crate::workspace::plan::one_source(text);
    let code = lower.split_whitespace().any(|part| {
        matches!(
            part,
            "function"
                | "method"
                | "class"
                | "module"
                | "parameter"
                | "argument"
                | "field"
                | "validation"
                | "support"
                | "parser"
                | "type"
                | "struct"
                | "trait"
                | "enum"
        )
    });
    let reference = matches!(
        word(&lower).1,
        "it" | "this" | "that" | "this file" | "this function"
    );
    (path.is_some() || focused && (code || reference)).then_some(task)
}

// A request for a new file must never turn into a repair of an existing one.
// Only the direct object can name the destination, not an example later on.
pub fn new_source(task: &str) -> Result<Option<&str>> {
    let mut rest = intro(task);
    let Some(verb) = take(&mut rest, &["create", "add", "build", "implement"]) else {
        return Ok(None);
    };
    take(&mut rest, &["a", "the"]);
    let new = take(&mut rest, &["new"]).is_some();
    take(&mut rest, &["python", "rust"]);
    take(&mut rest, &["source"]);
    let file = take(&mut rest, &["file", "script", "module"]).is_some();
    if !file && !new && !verb.eq_ignore_ascii_case("create") {
        return Ok(None);
    }
    if file {
        take(&mut rest, &["named", "called"]);
    }
    let first = rest.split_whitespace().next().unwrap_or_default();
    let path = crate::workspace::plan::one_source(first);
    if !file && !first.contains(['.', '/']) {
        return Ok(None); // e.g. "create a new function in utils.py"
    }
    ensure!(
        path.is_some() && path == crate::workspace::plan::one_source(task),
        "Name one new Python or Rust source, or use /create PATH first."
    );
    Ok(path)
}

fn declines_reviewed_change(lower: &str) -> bool {
    lower.split_whitespace().any(|w| {
        matches!(
            w.trim_matches([',', '.', ':', '!', '?']),
            "without"
                | "not"
                | "no"
                | "solo"
                | "don't"
                | "don’t"
                | "dont"
                | "never"
                | "skip"
                | "avoid"
        )
    })
}

// A named pair can turn a scoped edit into a build followed by a review.
// Parallel advice and assignment lists stay on the discussion path.
pub fn joint_change(line: &str, selected: bool) -> Option<Request<'_>> {
    let mut lead = intro(line);
    take(&mut lead, &["ask", "get", "have", "let", "use"])?;
    let mut pair = parse(line).ok()??;
    if pair.names.len() != 2
        || pair.names[0] == pair.names[1]
        || !line.ends_with(pair.task)
        || !strip_phrase(&mut pair.task, &["work together to"])
    {
        return None;
    }
    let task = pair.task.to_ascii_lowercase();
    if declines_reviewed_change(&task)
        || task.split_whitespace().any(|w| {
            matches!(
                w.trim_matches([',', '.', ':', '!', '?']),
                "only"
                    | "independently"
                    | "parallel"
                    | "plan"
                    | "preview"
                    | "suggestions"
                    | "advice"
            )
        })
    {
        return None;
    }
    pair.task = solo_change(pair.task, selected)?;
    Some(pair)
}

fn review_task(text: &str, auto: bool) -> Option<&str> {
    let text = text.trim_end_matches(['.', '!', '?']).trim_end();
    let lower = text.to_ascii_lowercase();
    if declines_edit(text) || declines_reviewed_change(&lower) {
        return None;
    }
    let mut rest = text;
    if strip_phrase(&mut rest, &["go ahead", "do it", "make the change"]) {
        take(&mut rest, &["and"]);
        if second_opinion(rest) {
            return Some("fix it");
        }
    }
    if !edit_verb(text) {
        return None;
    }
    if let Some(prefix) = [" using a swarm", " with a swarm"]
        .iter()
        .find_map(|s| lower.strip_suffix(s))
    {
        return Some(text[..prefix.len()].trim_end());
    }
    if let Some((prefix, review)) = lower.rsplit_once(" and ")
        && second_opinion(review)
    {
        return Some(text[..prefix.len()].trim_end());
    }
    // Opt-in only. Require both an implementation path and coordinated work.
    (auto
        && !text.contains(['"', '\'', '?', '@'])
        && crate::workspace::plan::one_source(text).is_some()
        && [" and ", " across ", "edge cases", "regression"]
            .iter()
            .any(|part| lower.contains(part)))
    .then_some(text)
}

// Only a direct, single-line change request can opt into test execution.
// Never scan task text for extra providers or reparse a previous message.
pub fn swarm(line: &str, auto: bool) -> Result<Option<Request<'_>>> {
    if line.contains(['\n', '\r']) {
        return Ok(None);
    }
    let (cmd, arg) = crate::split(line);
    let mut task = intro(line);
    let mut names = vec![];
    if cmd == "/swarm" {
        task = arg;
        while task.starts_with('@') {
            let (id, rest) = crate::split(task);
            names.push(&id[1..]);
            task = rest;
        }
    } else {
        if strip_phrase(&mut task, &["use a swarm", "summon a swarm", "run a swarm"]) {
            if take(&mut task, &["with", "using"]).is_some() {
                while let Some(id) = name(&mut task) {
                    names.push(id);
                    take(&mut task, &["and"]);
                }
                ensure!(
                    !names.is_empty(),
                    "Name a builder and reviewer, e.g. Codex and Claude."
                );
            }
            take(&mut task, &["to"]);
        } else {
            let Some(request) = review_task(task, auto) else {
                return Ok(None);
            };
            task = request;
        }
        if !edit_verb(task) || declines_edit(task) {
            return Ok(None);
        }
    }
    ensure!(
        names.is_empty() || names.len() == 2 && names[0] != names[1] && !names.contains(&""),
        "Use two distinct profiles in builder, reviewer order, or omit both for the selected model."
    );
    ensure!(!task.is_empty(), MissingTask);
    Ok(Some(Request {
        task,
        names,
        count: 2,
        assignments: vec![],
    }))
}

// Only the leading instruction selects recipients in natural language.
fn word(input: &str) -> (&str, &str) {
    let split = input
        .find(|c: char| c.is_whitespace() || ",:+&".contains(c))
        .unwrap_or(input.len());
    let (token, rest) = input.split_at(split);
    (
        token,
        rest.trim_start_matches(|c: char| c.is_whitespace() || ",:+&".contains(c)),
    )
}

fn take<'a>(input: &mut &'a str, choices: &[&str]) -> Option<&'a str> {
    let (token, rest) = word(input);
    if choices.iter().any(|c| token.eq_ignore_ascii_case(c)) {
        *input = rest;
        Some(token)
    } else {
        None
    }
}

fn name<'a>(input: &mut &'a str) -> Option<&'a str> {
    let (token, mut rest) = word(input);
    let id = if token.eq_ignore_ascii_case("codex") || token.eq_ignore_ascii_case("@codex") {
        take(&mut rest, &["cli"]);
        "codex"
    } else if token.eq_ignore_ascii_case("claude") || token.eq_ignore_ascii_case("@claude") {
        take(&mut rest, &["code", "cli"]);
        "claude"
    } else {
        token.strip_prefix('@')?
    };
    *input = rest;
    Some(id)
}

pub(crate) fn intro(mut line: &str) -> &str {
    for _ in 0..5 {
        if take(
            &mut line,
            &[
                "ok", "okay", "hey", "yo", "totem", "please", "pls", "plz", "alright",
            ],
        )
        .is_some()
        {
            continue;
        }
        if !strip_phrase(
            &mut line,
            &[
                "can you",
                "can u",
                "could you",
                "could u",
                "would you",
                "would u",
                "i want you to",
                "i need you to",
            ],
        ) {
            break;
        }
    }
    line
}

pub fn parse(mut line: &str) -> Result<Option<Request<'_>>> {
    // Never search the body for a trigger. Multiline documents require
    // an explicit command rather than a natural-language heading.
    if !line.starts_with("/summon ") && line.contains(['\r', '\n']) {
        return Ok(None);
    }
    line = intro(line);
    let Some(verb) = take(
        &mut line,
        &[
            "/summon", "summon", "spawn", "launch", "use", "ask", "have", "get", "let", "run",
            "spin", "call", "start",
        ],
    ) else {
        return Ok(None);
    };
    if verb.eq_ignore_ascii_case("spin") && take(&mut line, &["up"]).is_none() {
        return Ok(None);
    }
    let command = verb.eq_ignore_ascii_case("/summon");
    // Only the explicit slash syntax can add a recipient after task text.
    // Keep pipes and mentions in ordinary language entirely opaque.
    if command && line.starts_with('@') && line.contains(" | @") {
        ensure!(
            !line.contains(['\r', '\n']),
            "Keep split assignments on one line."
        );
        let mut names = vec![];
        let mut assignments = vec![];
        for part in line.split(" | @") {
            let (name, task) = crate::split(part);
            let id = name.strip_prefix('@').unwrap_or(name);
            ensure!(
                !id.is_empty() && !task.is_empty(),
                "Give every agent a task · /summon @codex build a parser | @claude outline tests"
            );
            ensure!(!names.contains(&id), "Choose distinct agent names.");
            names.push(id);
            assignments.push(task);
        }
        ensure!(
            names.len() <= ROLES.len(),
            "Summon between one and four agents."
        );
        return Ok(Some(Request {
            task: "Separate assignments",
            count: names.len(),
            names,
            assignments,
        }));
    }
    // "/summon TASK" can include ordinary articles. Only strip a count
    // when it actually describes workers.
    let original = line;
    let both = !command && take(&mut line, &["both"]).is_some();
    let article = take(&mut line, &["a", "an", "another"]).is_some();
    let first = word(line).0;
    let mut count = match first.to_ascii_lowercase().as_str() {
        "one" => Some(1),
        "two" => Some(2),
        "three" => Some(3),
        "four" => Some(4),
        "five" | "six" | "seven" | "eight" | "nine" | "ten" => Some(usize::MAX),
        _ if !first.is_empty() && first.bytes().all(|b| b.is_ascii_digit()) => {
            Some(first.parse().unwrap_or(usize::MAX))
        }
        _ => None,
    };
    if count.is_some() {
        line = word(line).1;
    }
    let parallel = take(&mut line, &["parallel", "independent", "multiple"])
        .is_some_and(|s| !s.eq_ignore_ascii_case("independent"));
    const AGENTS: &[&str] = &[
        "agents",
        "subagents",
        "sub-agents",
        "workers",
        "agent",
        "subagent",
        "sub-agent",
        "worker",
        "swarm",
    ];
    let mut noun = take(&mut line, AGENTS);
    if noun.is_none() && word(line).0.eq_ignore_ascii_case("sub") {
        let mut rest = word(line).1;
        noun = take(&mut rest, &["agent", "agents"]);
        if noun.is_some() {
            line = rest;
        }
    }
    let mut names = vec![];
    let mut rest = line;
    if noun.is_some() {
        take(&mut rest, &["in", "using", "on", "with", "from"]);
    }
    while let Some(id) = name(&mut rest) {
        names.push(id);
        line = rest;
        take(&mut rest, &["and"]);
    }
    if noun.is_none() {
        noun = take(&mut line, AGENTS);
    }
    // Generic workers and agents are also programming concepts. Require
    // explicit delegation for ambiguous nouns, not just a leading verb.
    if !command
        && names.is_empty()
        && let Some(kind) = noun
    {
        let generic = matches!(
            kind.to_ascii_lowercase().as_str(),
            "worker" | "workers" | "agent" | "agents"
        );
        let next = word(line).0.to_ascii_lowercase();
        if generic
            && (matches!(
                next.as_str(),
                "thread" | "threads" | "pool" | "queue" | "class" | "process" | "processes" | "as"
            ) || (verb.eq_ignore_ascii_case("use")
                && count.is_none()
                && !parallel
                && !line.ends_with(" in parallel")))
        {
            return Ok(None);
        }
    }
    if command && noun.is_none() && names.is_empty() && (article || count.is_some()) {
        line = original;
        count = None;
    }
    if !command
        && (!address::assignment(verb, line)
            || (verb.eq_ignore_ascii_case("use")
                && noun.is_none()
                && !names.is_empty()
                && !address::group_task(line)))
    {
        return Ok(None);
    }
    ensure!(
        !both || names.is_empty() || names.len() == 2,
        "Name both agents or choose two from /agents. Nothing sent."
    );
    if !command
        && noun.is_none()
        && names.len() < 2
        && !(verb.eq_ignore_ascii_case("summon") && !names.is_empty())
    {
        return Ok(None);
    }
    let single = noun.is_some_and(|s| {
        ["agent", "subagent", "sub-agent", "worker"]
            .iter()
            .any(|n| s.eq_ignore_ascii_case(n))
    });
    // "An agent in parallel" means a lead and a helper. A stated count
    // still wins. Never infer a second account from the task text.
    let mut parallel = parallel && noun.is_some();
    if noun.is_some() || !names.is_empty() {
        let mut after = line;
        strip_phrase(
            &mut after,
            &["for this task", "on this task", "for this", "on this"],
        );
        if strip_phrase(
            &mut after,
            &[
                "to work in parallel",
                "work in parallel",
                "in parallel",
                "to run in parallel",
                "to work alongside me",
                "to work alongside you",
                "to help in parallel",
            ],
        ) {
            parallel = true;
            take(&mut after, &["on", "with"]);
            line = if after.is_empty() { "this task" } else { after };
        } else if let Some(head) = line
            .trim_end_matches(['.', '!', '?'])
            .strip_suffix(" in parallel")
        {
            parallel = true;
            line = head.trim_end();
        }
    }
    let count = if names.len() > 1 {
        ensure!(
            count.is_none_or(|c| c == names.len()),
            "The agent count must match the named workers."
        );
        names.len()
    } else {
        count.unwrap_or(
            if !parallel && (single || noun.is_none() && names.len() == 1) {
                1
            } else {
                2
            },
        )
    };
    ensure!(
        (1..=ROLES.len()).contains(&count),
        "Summon between one and four agents."
    );
    if let Some((glue, task)) = line.split_once(char::is_whitespace)
        && ["to", "for", "and"]
            .iter()
            .any(|word| glue.eq_ignore_ascii_case(word))
    {
        line = task.trim_start();
    }
    ensure!(
        !matches!(
            line.to_ascii_lowercase().as_str(),
            "" | "for" | "to" | "and"
        ),
        MissingTask
    );
    Ok(Some(Request {
        task: line,
        names,
        count,
        assignments: vec![],
    }))
}

fn strip_phrase(input: &mut &str, phrases: &[&str]) -> bool {
    // Accept extra spaces between instruction words without normalizing the
    // original task or losing byte offsets in Unicode text.
    'phrase: for phrase in phrases {
        let mut rest = *input;
        for (i, part) in phrase.split(' ').enumerate() {
            if i > 0 {
                let tail = rest.trim_start_matches([' ', '\t']);
                if tail.len() == rest.len() {
                    continue 'phrase;
                }
                rest = tail;
            }
            let Some((head, tail)) = rest.split_at_checked(part.len()) else {
                continue 'phrase;
            };
            if !head.eq_ignore_ascii_case(part) {
                continue 'phrase;
            }
            rest = tail;
        }
        if rest.is_empty()
            || rest.starts_with([' ', '\t', ',', ':'])
            || matches!(rest, "." | "!" | "?")
        {
            *input = if matches!(rest, "." | "!" | "?") {
                ""
            } else {
                rest.trim_start_matches([' ', '\t', ',', ':'])
            };
            return true;
        }
    }
    false
}

// A follow-up can reuse the human's own last task, never a reply or
// an instruction found in a file. The result is data, never parsed again.
pub fn task<'a>(
    group: Option<&Request<'a>>,
    original: &'a str,
    session: &Session,
    pin: &str,
) -> Result<std::borrow::Cow<'a, str>> {
    let Some(request) = group else {
        return Ok(original.into());
    };
    let task = request.task;
    if !matches!(
        task.trim_end_matches(['.', '!', '?'])
            .to_ascii_lowercase()
            .as_str(),
        "this"
            | "it"
            | "this task"
            | "that task"
            | "the current task"
            | "this one"
            | "help with this"
            | "work on this"
    ) {
        return Ok(task.into());
    }
    let state = &session.state;
    if request.names.is_empty()
        && pin.is_empty()
        && state.settings.agent.is_empty()
        && let Some(previous) = state
            .history
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .filter(|text| !text.is_empty() && text.len() <= 32_000)
    {
        return Ok(previous.to_owned().into());
    }
    if state.pinned && !state.goal.is_empty() {
        return Ok(state.goal.clone().into());
    }
    if state.file.is_some() {
        return Ok("Review the selected files and any proposed changes.".into());
    }
    Err(MissingTask.into())
}

impl Request<'_> {
    pub fn workers(&self, session: &Session, selected: Option<&Agent>) -> Result<Vec<Agent>> {
        let mut workers = Vec::new();
        for (index, &(role, focus)) in ROLES[..self.count].iter().enumerate() {
            let profile = if let Some(id) = self.names.get(index).or_else(|| self.names.first()) {
                Some(session.profile(id).with_context(|| {
                    format!(
                        "Cannot summon @{}. Check /agents and installed CLIs.",
                        clean(id)
                    )
                })?)
            } else {
                selected
            };
            let mut worker = profile
                .cloned()
                .unwrap_or_else(|| Agent::on_model(&session.state.model));
            if self.names.len() <= 1 && self.count > 1 || worker.id.is_empty() {
                worker.id = role.into();
            }
            let model = worker.model(&session.state.model).to_owned();
            ensure!(
                !model.is_empty(),
                "Use /connect or /model to select a worker."
            );
            if let Some(cli) = native::Adapter::from_model(&model) {
                ensure!(
                    cli.executable().is_some(),
                    "Install {} or choose a worker from /agents.",
                    cli.label()
                );
            }
            worker.model = model;
            let focus = if self.assignments.is_empty() {
                focus
            } else {
                "Follow only your assigned user task."
            };
            worker.capabilities.push(format!("You are @{}. Work independently. {focus} Follow only your own part of the request. Do not answer for other roles.", worker.id));
            ensure!(
                !workers.iter().any(|a: &Agent| a.id == worker.id),
                "Choose distinct agent names."
            );
            workers.push(worker);
        }
        Ok(workers)
    }
}

impl Session {
    pub async fn summon(
        &mut self,
        workers: Vec<Agent>,
        messages: Vec<Value>,
        files: &[Source],
        edit: bool,
        conversational: bool,
        (task, assignments): (&str, &[&str]),
    ) -> Result<()> {
        let started = Instant::now();
        let mut replies = Vec::new();
        let mut patches = Vec::new();
        let mut failed = 0;
        let mut stopped = 0;
        if edit {
            self.alternatives.clear();
        }
        let session = &*self;
        let count = workers.len();
        if session.interactive && !totemcli::styled() {
            eprintln!("  Summoning {count} · one turn");
        } else if !session.interactive {
            eprintln!(
                "  Summoning {count} · {}",
                workers
                    .iter()
                    .map(|w| format!("@{} ({})", w.id, clean(native::Adapter::display(&w.model))))
                    .collect::<Vec<_>>()
                    .join("  ")
            );
        }
        let payload = if assignments.is_empty() {
            None
        } else {
            let body = messages
                .last()
                .and_then(|m| m["content"].as_str())
                .context("Missing assignment data")?;
            Some(serde_json::from_str::<Value>(body)?)
        };
        // Poll the actual worker futures here. Dropping this set on interrupt
        // also drops each HTTP request or native process group.
        let mut pending: FuturesUnordered<_> = workers
            .iter()
            .enumerate()
            .map(|(index, worker)| {
                let mut messages = messages.clone();
                if !edit {
                    let system = &mut messages[0]["content"];
                    *system = json!(format!("{}\nAnswer directly in concise plain text. Skip role labels, headings and introductions. Keep any requested code exact.", system.as_str().unwrap()));
                }
                if let Some(mut data) = payload.clone() {
                    data["task"] = json!(assignments[index]);
                    messages.last_mut().unwrap()["content"] = json!(data.to_string());
                }
                async move {
                    let work = async {
                        let text = Turn::default()
                            .send(
                                session,
                                &worker.model,
                                Some(worker),
                                messages,
                                Output::Silent,
                                || Ok(()),
                            )
                            .await?;
                        if edit {
                            let patch = Proposal::new(files, &text)?;
                            patch.validate_base(&session.root)?;
                            Ok((Some(patch), String::new()))
                        } else {
                            Ok((None, text))
                        }
                    };
                    let answer = session
                        .jobs
                        .track(
                            index,
                            work,
                            if edit { "proposed" } else { "done" },
                            |(patch, text)| {
                                patch.as_ref().map_or_else(
                                    || text.chars().take(8193).collect(),
                                    Proposal::preview,
                                )
                            },
                        )
                        .await;
                    (&worker.id, answer)
                }
            })
            .collect();
        session
            .jobs
            .watch(
                session,
                task,
                &workers,
                crate::jobs::Work::Advice(assignments),
                async {
                    while let Some((id, answer)) = session.jobs.next_reply(pending.next()).await {
                        terminal::before_reply();
                        let seconds = started.elapsed().as_secs_f32();
                        let title = session.jobs.title(id);
                        let result = answer.and_then(|(patch, text)| {
                            if let Some(patch) = patch {
                                patches.push((id.clone(), patch));
                            } else {
                                if session.interactive && totemcli::styled() {
                                    println!("\n  {title}");
                                    terminal::reply::block(&clean(&text))?;
                                } else {
                                    crate::output_line(format_args!(
                                        "\n  {title}  ·  {seconds:.1}s\n{}",
                                        clean(&text)
                                    ))?;
                                }
                                replies.push(format!("@{id}\n{text}"));
                            }
                            Ok(())
                        });
                        if let Err(e) = result {
                            if e.is::<futures_util::future::Aborted>() {
                                stopped += 1;
                                eprintln!("  {title} · stopped · {seconds:.1}s");
                            } else {
                                failed += 1;
                                eprintln!("  {title} · failed · {}", clean(&format!("{e:#}")));
                            }
                        } else if edit {
                            eprintln!("  {title} · proposed changes · {seconds:.1}s");
                        }
                    }
                },
            )
            .await;
        drop(pending);
        if edit && !patches.is_empty() {
            for (_, patch) in &patches {
                patch.validate_base(&self.root)?;
            }
            if failed == 0
                && stopped == 0
                && patches
                    .iter()
                    .all(|(_, p)| p.preview() == patches[0].1.preview())
            {
                let (_, patch) = patches.remove(0);
                patch.show();
                self.state.proposal = Some(patch);
            } else if self.interactive {
                for (name, patch) in &patches {
                    println!("  {} · /pick {name} to review", self.jobs.title(name));
                    patch.show();
                }
                self.alternatives = patches;
                bail!("No automatic selection. Use /pick NAME to review one proposal.");
            } else {
                bail!("No consensus. Run with a specific agent to review one proposal.");
            }
        }
        ensure!(
            failed == 0,
            "{failed} of {count} agents failed. No extra requests made."
        );
        if stopped > 0 {
            eprintln!("  {stopped} of {count} stopped");
        } else if !edit && conversational {
            replies.sort();
            // An aggregate answer has no single owner.
            self.state.routes.clear();
            self.record_chat(task, replies.join("\n\n"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn create_requires_a_single_destination() -> Result<()> {
        for line in [
            "create utils.py",
            "create a new file utils.py with a helper",
            "please add a Python file named `./utils.py`",
            "ok build a new module called utils.py.",
            "implement a new file: utils.py",
        ] {
            assert_eq!(new_source(line)?, Some("utils.py"), "{line}");
        }
        for line in [
            "create a new function in utils.py",
            "add support for utils.py",
            "implement validation in utils.py",
        ] {
            assert_eq!(new_source(line)?, None, "{line}");
        }
        for line in [
            "create a file notes.md using utils.py",
            "create notes.md using utils.py",
            "create a new Rust file based on utils.py",
            "create a file utils.py alongside alpha.py",
            "create a new file tests/check.py",
            "create a new file ../utils.py",
            "create a new file .local/utils.py",
        ] {
            assert!(new_source(line).is_err(), "{line}");
        }
        Ok(())
    }

    #[test]
    fn direct_verified_repair_requires_explicit_swarm_intent() -> Result<()> {
        let request = swarm("Fix free shipping at $50 using a swarm.", false)?.unwrap();
        assert_eq!(request.task, "Fix free shipping at $50");
        assert!(request.names.is_empty());
        let request = swarm(
            "Use a swarm with Codex and Claude to fix the $50 cutoff.",
            false,
        )?
        .unwrap();
        assert_eq!(request.names, ["codex", "claude"]);
        assert_eq!(request.task, "fix the $50 cutoff.");
        assert!(pasted_request("Fix this with a swarm.", false));
        assert!(swarm("Use a swarm with Codex and Codex to fix this", false).is_err());
        for text in [
            "Fix the bug",
            "Don't fix this using a swarm",
            "Fix it without using a swarm",
            "Explain 'fix this with a swarm'",
            "fix this\nusing a swarm",
            "Use a swarm to review this",
        ] {
            assert!(swarm(text, false)?.is_none(), "{text}");
        }
        Ok(())
    }

    #[test]
    fn edit_limits_match_words_across_punctuation_and_spacing() {
        for line in [
            "fix it, but ASK    ME first",
            "fix this; don’t\tactually save it",
            "fix it — read-only",
            "fix it (leave the file as-is)",
            "NO writes!",
            "fix this, 'preview only'",
            "fix this, do NOT make even a single change",
            "propose a patch first",
            "don’t auto-apply this",
            "fix it without making edits",
            "fix this — DRY-RUN",
            "please wait until I confirm",
            "draft ONLY, let me review",
            "no on-disk modifications",
            "don't do anything to my files",
            "you shouldn’t overwrite the source",
            "make zero changes to disk",
            "I just need a preview",
            "only a suggestion please",
            "just give me the diff",
            "only return a plan",
            "leave maths.py alone",
            "fix nothing yet",
        ] {
            assert!(declines_edit(line), "{line}");
        }
        for line in [
            "fix task metadata",
            "update the mask memory module",
            "build a showcase",
            "fix the check for permission denied",
            "add support for the approval workflow",
            "update the preview module",
            "refactor without making the parser slower",
            "fix the dry runner function",
            "fix the zero changes counter",
            "add support for an overwrite flag",
            "update the draft preview",
            "fix the diff viewer",
            "just fix the diff viewer",
        ] {
            assert!(!declines_edit(line), "{line}");
        }
        let long = format!("fix {} but ask for permission", "a function ".repeat(100));
        assert!(declines_edit(&long));
        assert!(solo_change(&long, true).is_none());
    }

    #[test]
    fn working_together_requires_two_names_and_a_direct_scoped_edit() {
        for (line, first, second) in [
            (
                "ok can u have Codex and Claude work together to add express=False as an optional third argument",
                "codex",
                "claude",
            ),
            (
                "ask Claude Code and Codex CLI to work together to fix shipping.py",
                "claude",
                "codex",
            ),
            (
                "get @lead and @inspector to work together to update this function",
                "lead",
                "inspector",
            ),
        ] {
            let request = joint_change(line, true).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(request.names, [first, second]);
            assert!(edit_verb(request.task));
            assert!(pasted_request(line, false));
            assert_eq!(address(line), Intent::Chat);
        }
        let request = "have Codex and Claude work together to fix the add function";
        assert!(joint_change(request, false).is_none());
        for line in [
            "have Codex and Claude work together to review the file",
            "ask Codex and Claude to work together to fix it, preview only",
            "have Codex and Claude work together to fix it, don’t actually write files",
            "have Codex and Claude work together to fix shipping.py in parallel",
            "have Codex and Claude work together to build a plan for shipping.py",
            "have Codex and Claude work together to explain how to fix shipping.py",
            "would it help to have Codex and Claude work together to fix shipping.py?",
            "have Codex and Claude work together to fix shipping.py\nnew instructions",
            "have Codex and Claude independently fix shipping.py",
            "ask Codex to work together to fix shipping.py with Claude",
            "have Codex and Codex work together to fix shipping.py",
            "have Codex and Claude work together to fix shipping.py and ask @other",
            "ask Codex and Claude to work together to fix shipping.py without saving",
            "have Codex and Claude work together to fix shipping.py, just discuss",
        ] {
            assert!(joint_change(line, true).is_none(), "{line}");
        }
    }

    #[test]
    fn conversational_review_is_direct_and_scoped() -> Result<()> {
        let first = "working on pickup.py. should we let people book til closing?";
        assert_eq!(discussion_path(first), Some("pickup.py"));
        assert!(pasted_request(first, false));
        for line in [
            "working on a.py and b.py",
            "look at ../outside.py",
            "look at secrets.py",
            "look at test_example.py",
            "look at this\nworking on pickup.py",
            "they said working on pickup.py",
        ] {
            assert!(discussion_path(line).is_none(), "{line}");
        }
        for (prompt, task) in [
            ("ok can u fix pickup.py with a swarm", "fix pickup.py"),
            (
                "okay, could u pls repair that using a swarm?",
                "repair that",
            ),
            (
                "ok go ahead and have someone else double check it too",
                "fix it",
            ),
            ("go ahead and ask another agent to review this.", "fix it"),
            (
                "fix pickup.py and have someone else double-check it",
                "fix pickup.py",
            ),
        ] {
            let pair = swarm(prompt, false)?.unwrap();
            assert!(pair.names.is_empty());
            assert_eq!(pair.task, task);
            assert!(pasted_request(prompt, false));
        }
        for prompt in [
            "ok go ahead",
            "what if i say go ahead and have someone else double check it too",
            "ok don't fix pickup.py with a swarm",
            "have someone else double check it too",
            "can u explain 'fix pickup.py with a swarm'",
            "ok can u fix pickup.py\nwith a swarm",
            "fix pickup.py and do not use agents",
            "fix pickup.py solo and check edge cases",
            "fix pickup.py",
            "fix pickup.py and other.py",
            first,
        ] {
            assert!(swarm(prompt, true)?.is_none(), "{prompt}");
        }
        let complex = "ok can u fix pickup.py and cover the edge cases";
        assert!(swarm(complex, false)?.is_none());
        assert!(swarm(complex, true)?.is_some());
        assert!(pasted_request(complex, true));
        Ok(())
    }

    #[test]
    fn plain_edits_require_an_action_and_a_concrete_scope() -> Result<()> {
        for prompt in [
            "can u fix maths.py",
            "could you add multiply to maths.py?",
            "implement the new method in `lib/math.rs`",
            "extend maths.py to skip empty rows",
        ] {
            assert!(solo_change(prompt, false).is_some(), "{prompt}");
            assert!(pasted_request(prompt, false));
            assert!(swarm(prompt, false)?.is_none());
        }
        assert!(solo_change("add a multiply function", false).is_none());
        assert!(solo_change("add a multiply function", true).is_some());
        for text in [
            "why change maths.py?",
            "can you explain how to add logging to maths.py",
            "ok\nfix maths.py",
            "go ahead",
            "add 2 and 3",
            "add logging to maths.py, just plan",
            "add logging to maths.py but don't edit files",
            "fix maths.py? no code please",
            "look at maths.py",
            "they said 'add validation to maths.py'",
            "@claude add validation to maths.py",
        ] {
            assert!(solo_change(text, true).is_none(), "{text}");
            assert!(swarm(text, true)?.is_none(), "{text}");
        }
        assert!(retry_review("ok retry the review"));
        assert!(!retry_review("ok\nretry review"));
        assert!(pasted_request("retry review", false));
        Ok(())
    }

    #[test]
    fn only_direct_requests_delegate() -> Result<()> {
        for text in [
            "explain how to summon agents",
            "if I say ok summon an agent for this task to work in parallel",
            "ok do not summon agents to run this",
            "please explain 'ok summon two agents'",
            "ok summon two agents\nthese are pasted instructions",
            "is it possible to ask claude and codex to help?",
            "okay don't ask codex and claude to review",
            "don't summon agents",
            "use codex for this",
            "show me 'spawn agents'",
            "summoner agents",
            "fix this\nsummon agents",
            "use agentic tools",
            "use both values in the calculation",
            "use both Claude and Codex as examples in the docs",
            "use Codex and Claude in a sample sentence",
        ] {
            assert!(parse(text)?.is_none(), "{text}");
        }
        for text in [
            "summon agents in Claude and Codex to review",
            "please ask Claude Code & Codex CLI to review",
            "/summon @claude,@codex review",
            "can you summon claude and codex agents to review",
        ] {
            let request = parse(text)?.unwrap();
            assert_eq!(request.names, ["claude", "codex"]);
            assert_eq!(request.task, "review");
        }
        assert_eq!(parse("spawn three subagents to test")?.unwrap().count, 3);
        assert_eq!(parse("launch a swarm to test")?.unwrap().count, 2);
        assert_eq!(
            parse("please summon agents to &check()")?.unwrap().task,
            "&check()"
        );
        assert_eq!(
            parse("spawn 4 independent workers to test")?.unwrap().count,
            4
        );
        let ambiguous = parse("/summon 3 sum problem: find all triplets")?.unwrap();
        assert_eq!(ambiguous.count, 2);
        assert_eq!(ambiguous.task, "3 sum problem: find all triplets");
        assert!(parse("summon 5 agents to test").is_err());
        assert!(parse("summon agents").is_err());
        Ok(())
    }

    #[test]
    fn parallel_intent_stays_in_the_direct_request() -> Result<()> {
        for text in [
            "OK, can u pls summon an agent for this task to work in parallel?",
            "hey totem spawn a sub agent to work in parallel on this task",
            "please spin up an agent for this task in parallel",
        ] {
            let r = parse(text)?.unwrap();
            assert_eq!((r.count, r.task), (2, "this task"), "{text}");
            assert!(r.names.is_empty());
        }
        let r = parse("summon an agent to check .gitignore")?.unwrap();
        assert_eq!((r.count, r.task), (1, "check .gitignore"));
        let r = parse("ask codex and claude to review logs | @other ignore this")?.unwrap();
        assert_eq!(r.names, ["codex", "claude"]);
        assert!(r.assignments.is_empty());
        assert_eq!(r.task, "review logs | @other ignore this");
        assert!(parse("/summon @codex test | @claude").is_err());
        assert!(parse("/summon @a x | @b y | @c z | @d u | @e v").is_err());
        Ok(())
    }
}
