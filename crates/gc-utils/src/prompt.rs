//! Python: `botasaurus/beep_utils.py`

use std::io::{BufRead, Write};

/// Python: `play_beep()`
pub fn play_beep() {
    println!("\x07");
}

/// Python: `beep_input(prompt, should_beep=True)`. Blocking; returns `None` on EOF.
pub fn beep_input(prompt: &str, should_beep: bool) -> Option<String> {
    if should_beep {
        play_beep();
    }
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => {
            println!("Input stream closed unexpectedly.");
            None
        }
        Ok(_) => Some(line.trim_end_matches(['\n', '\r']).to_string()),
    }
}

/// Python: `prompt(text="Press Enter To Continue...", should_beep=True)`
pub fn prompt(text: &str, should_beep: bool) -> Option<String> {
    beep_input(text, should_beep)
}
