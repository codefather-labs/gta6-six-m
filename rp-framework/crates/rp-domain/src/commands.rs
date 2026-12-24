use crate::error::DomainError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedChatInput {
    LocalSpeech(String),
    Me(String),
    Do(String),
    Ooc(String),
    Pm { target_name: String, text: String },
    Pay { target_name: String, amount: i64 },
    SetJob { target_name: String, job_id: String, grade: u16 },
}

/// Parses raw chat input into either local RP speech or a structured RP command.
pub fn parse_chat_input(raw: &str) -> Result<ParsedChatInput, DomainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DomainError::Validation("empty chat message".into()));
    }
    if !trimmed.starts_with('/') {
        return Ok(ParsedChatInput::LocalSpeech(trimmed.to_string()));
    }

    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
    let rest = parts.next().unwrap_or("").trim();

    match cmd.as_str() {
        "/me" => {
            if rest.is_empty() {
                return Err(DomainError::InvalidCommand("usage: /me <action>".into()));
            }
            Ok(ParsedChatInput::Me(rest.to_string()))
        }
        "/do" => {
            if rest.is_empty() {
                return Err(DomainError::InvalidCommand("usage: /do <description>".into()));
            }
            Ok(ParsedChatInput::Do(rest.to_string()))
        }
        "/ooc" => {
            if rest.is_empty() {
                return Err(DomainError::InvalidCommand("usage: /ooc <message>".into()));
            }
            Ok(ParsedChatInput::Ooc(rest.to_string()))
        }
        "/pm" => {
            let mut sub = rest.splitn(2, char::is_whitespace);
            let target = sub.next().unwrap_or("").trim();
            let text = sub.next().unwrap_or("").trim();
            if target.is_empty() || text.is_empty() {
                return Err(DomainError::InvalidCommand("usage: /pm <target> <message>".into()));
            }
            Ok(ParsedChatInput::Pm {
                target_name: target.to_string(),
                text: text.to_string(),
            })
        }
        "/pay" => {
            let mut sub = rest.split_whitespace();
            let target = sub.next().unwrap_or("");
            let amount_str = sub.next().unwrap_or("");
            if target.is_empty() || amount_str.is_empty() {
                return Err(DomainError::InvalidCommand("usage: /pay <target> <amount>".into()));
            }
            let amount: i64 = amount_str
                .parse()
                .map_err(|_| DomainError::InvalidCommand("amount must be a positive integer".into()))?;
            if amount <= 0 {
                return Err(DomainError::InvalidCommand("amount must be > 0".into()));
            }
            Ok(ParsedChatInput::Pay {
                target_name: target.to_string(),
                amount,
            })
        }
        "/setjob" => {
            let mut sub = rest.split_whitespace();
            let target = sub.next().unwrap_or("");
            let job_id = sub.next().unwrap_or("");
            let grade_str = sub.next().unwrap_or("0");
            if target.is_empty() || job_id.is_empty() {
                return Err(DomainError::InvalidCommand(
                    "usage: /setjob <target> <job_id> [grade]".into(),
                ));
            }
            let grade: u16 = grade_str
                .parse()
                .map_err(|_| DomainError::InvalidCommand("grade must be an integer".into()))?;
            Ok(ParsedChatInput::SetJob {
                target_name: target.to_string(),
                job_id: job_id.to_string(),
                grade,
            })
        }
        other => Err(DomainError::InvalidCommand(format!("unknown command: {other}"))),
    }
}
