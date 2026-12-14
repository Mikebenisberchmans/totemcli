//! Local, one-turn delegation. Only a direct request from the user can
//! start workers. No model replies, documents, history or piped input.
use crate::{Agent, Output, Proposal, Session, Source, Turn, native, provider::clean, terminal};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::Value;
use std::time::Instant;

const ROLES: [(&str, &str); 4] = [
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
}

// Tokenize only the leading instruction. Keep all code and punctuation in the
// task intact. Names outside this short prefix cannot opt in another account.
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
    for intro in [
        "hey totem",
        "please",
        "can you",
        "could you",
        "can u",
        "i want you to",
        "please",
    ] {
        if let Some((head, tail)) = line.split_at_checked(intro.len())
            && head.eq_ignore_ascii_case(intro)
            && tail.starts_with([' ', ','])
        {
            line = tail.trim_start_matches([' ', ',']);
        }
    }
    let Some(verb) = take(
        &mut line,
        &[
            "/summon", "summon", "spawn", "launch", "use", "ask", "have", "run", "spin",
        ],
    ) else {
        return Ok(None);
    };
    if verb.eq_ignore_ascii_case("spin") && take(&mut line, &["up"]).is_none() {
        return Ok(None);
    }
    let command = verb == "/summon";
    // "/summon TASK" can include ordinary articles. Only strip a count
    // when it actually describes workers.
    let original = line;
    let article = take(&mut line, &["a", "an"]).is_some();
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
    take(&mut line, &["parallel", "independent", "multiple"]);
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
    let count = if names.len() > 1 {
        ensure!(
            count.is_none_or(|c| c == names.len()),
            "The agent count must match the named workers."
        );
        names.len()
    } else {
        count.unwrap_or(if single || noun.is_none() && names.len() == 1 {
            1
        } else {
            2
        })
    };
    ensure!(
        (1..=ROLES.len()).contains(&count),
        "Summon between one and four agents."
    );
    if let Some(tail) = line.strip_prefix("in parallel ") {
        line = tail;
    }
    if let Some((glue, task)) = line.split_once(char::is_whitespace)
        && ["to", "for", "and"]
            .iter()
            .any(|word| glue.eq_ignore_ascii_case(word))
    {
        line = task.trim_start();
    }
    ensure!(!line.is_empty(), MissingTask);
    Ok(Some(Request {
        task: line,
        names,
        count,
    }))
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
            worker.capabilities.push(format!(
                "You are @{}. Work independently. Follow your assignment if the user names your role or model. Default focus: {focus}",
                worker.id
            ));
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
        task: &str,
    ) -> Result<()> {
        let started = Instant::now();
        let mut replies = Vec::new();
        let mut patches = Vec::new();
        let mut failed = 0;
        let session = &*self;
        let count = workers.len();
        eprintln!(
            "  Summoning {count} · {}",
            workers
                .iter()
                .map(|w| format!("@{} ({})", w.id, clean(native::Adapter::display(&w.model))))
                .collect::<Vec<_>>()
                .join("  ")
        );
        // Poll the actual worker futures here. Dropping this set on interrupt
        // also drops each HTTP request or native process group.
        let mut pending: FuturesUnordered<_> = workers
            .iter()
            .map(|worker| {
                let messages = messages.clone();
                async move {
                    let answer = Turn::default()
                        .send(
                            session,
                            &worker.model,
                            Some(worker),
                            messages,
                            Output::Silent,
                            || Ok(()),
                        )
                        .await;
                    (&worker.id, answer)
                }
            })
            .collect();
        while let Some((id, answer)) = pending.next().await {
            terminal::before_reply();
            let seconds = started.elapsed().as_secs_f32();
            let result = answer.and_then(|text| {
                if edit {
                    let patch = Proposal::new(files, &text)?;
                    patch.validate_base(&session.root)?;
                    patches.push((id.clone(), patch));
                } else {
                    println!("\n  @{id}  ·  {seconds:.1}s\n{}", clean(&text));
                    replies.push(format!("@{id}\n{text}"));
                }
                Ok(())
            });
            if let Err(e) = result {
                failed += 1;
                eprintln!("  @{id} · failed · {}", clean(&format!("{e:#}")));
            } else if edit {
                eprintln!("  @{id} · proposed changes · {seconds:.1}s");
            }
        }
        drop(pending);
        if edit && !patches.is_empty() {
            for (_, patch) in &patches {
                patch.validate_base(&self.root)?;
            }
            if failed == 0
                && patches
                    .iter()
                    .all(|(_, p)| p.preview() == patches[0].1.preview())
            {
                let (_, patch) = patches.remove(0);
                patch.show();
                self.state.proposal = Some(patch);
            } else if self.interactive {
                for (name, patch) in &patches {
                    println!("  @{name} · /pick {name} to review");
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
        if !edit && conversational {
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
}
