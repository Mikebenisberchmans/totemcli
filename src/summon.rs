//! Local, one-turn delegation. Only a direct request from the user can
//! start workers. No model replies, documents, history or piped input.
use crate::{Agent, Output, Proposal, Session, Source, Turn, native, provider::clean, terminal};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::time::Instant;

pub(crate) const ROLES: [(&str, &str); 4] = [
    (
        "builder",
        "Prioritize a concrete implementation and explain the key design choice.",
    ),
    (
        "reviewer",
        "Independently check correctness, counterexamples and regressions. Give actionable fixes.",
    ),
    (
        "tester",
        "Focus on coverage, boundary cases and concrete tests.",
    ),
    (
        "maintainer",
        "Look for a simpler solution, compatibility risks and maintenance costs.",
    ),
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

pub fn pasted_request(line: &str) -> bool {
    let (cmd, arg) = crate::split(line);
    let task = if matches!(cmd, "/edit" | "/trace" | "/solve" | "/fix" | "/plan") {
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

pub fn parse(mut line: &str) -> Result<Option<Request<'_>>> {
    // Never search the body for a trigger. Multiline documents require
    // an explicit command rather than a natural-language heading.
    if !line.starts_with("/summon ") && line.contains(['\r', '\n']) {
        return Ok(None);
    }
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
    let Some(verb) = take(
        &mut line,
        &[
            "/summon", "summon", "spawn", "launch", "use", "ask", "have", "run", "spin", "call",
            "start",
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
    let article = take(&mut line, &["a", "an", "another"]).is_some();
    let first = word(line).0;
    let count = match first.to_ascii_lowercase().as_str() {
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
    if command && noun.is_none() && names.is_empty() && article {
        line = original;
    }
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
    for phrase in phrases {
        if let Some((head, tail)) = input.split_at_checked(phrase.len())
            && head.eq_ignore_ascii_case(phrase)
            && (tail.is_empty()
                || tail.starts_with([' ', ',', ':'])
                || matches!(tail, "." | "!" | "?"))
        {
            *input = if matches!(tail, "." | "!" | "?") {
                ""
            } else {
                tail.trim_start_matches([' ', ',', ':'])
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
            worker.capabilities.push(format!("You are @{}. Work independently. Follow your assignment if the user names your role or model. Default focus: {focus}",worker.id));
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
            .watch(session, task, &workers, Some(assignments), async {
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
                                println!("\n  {title}  ·  {seconds:.1}s\n{}", clean(&text));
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
            })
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
            eprintln!("  {stopped} of {count} stopped · /jobs to inspect the remaining results");
        } else if !edit && conversational {
            replies.sort();
            self.record_chat(task, replies.join("\n\n"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
