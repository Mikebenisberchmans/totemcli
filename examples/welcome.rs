//! Standalone design preview. No prompt is submitted and no agent is launched.
use std::io::{self, IsTerminal};
use totemcli::{columns, welcome};

fn main() {
    if !io::stdout().is_terminal() || std::env::var("TERM").as_deref() == Ok("dumb") {
        println!("TotemCLI");
        return;
    }
    totemcli::start_page();
    print!("{}", welcome(columns()));
}
