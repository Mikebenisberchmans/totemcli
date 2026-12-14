//! Standalone design preview. No prompt is submitted and no agent is launched.
use std::io::{self, IsTerminal};
use totemcode::{columns, welcome};

fn main() {
    if !io::stdout().is_terminal() || std::env::var("TERM").as_deref() == Ok("dumb") {
        println!("TotemCode");
        return;
    }
    let width = columns();
    print!("{}", welcome(width));
    if width >= 44 {
        println!("  TotemCode · design preview");
    }
}
