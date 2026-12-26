//! Text given as an argument, or on standard input in its place.

use std::io::{IsTerminal, Read};

pub(super) async fn given_or_stdin(
    given: Option<String>,
    what: &'static str,
) -> Result<String, String> {
    let text = match given {
        Some(text) => text,
        None => tokio::task::spawn_blocking(move || {
            let mut stdin = std::io::stdin();
            if stdin.is_terminal() {
                eprintln!("Paste the {what}, then end the input (Ctrl-D):");
            }
            let mut buf = String::new();
            stdin
                .read_to_string(&mut buf)
                .map(|_| buf)
                .map_err(|e| format!("reading the {what} from standard input: {e}"))
        })
        .await
        .map_err(|e| format!("reading the {what} from standard input: {e}"))??,
    };
    nonempty(&text, what)
}

pub(super) fn nonempty(text: &str, what: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        Err(format!(
            "no {what} given, either as an argument or on standard input"
        ))
    } else {
        Ok(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_trimmed_and_must_not_be_empty() {
        assert_eq!(nonempty("  abc\n", "ticket").as_deref(), Ok("abc"));
        assert!(nonempty(" \n", "ticket").is_err());
    }
}
