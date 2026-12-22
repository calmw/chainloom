//! SMTP delivery for account OTP. Missing SMTP_URL keeps the previous 503 path.
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor, message::Mailbox,
    transport::smtp::authentication::Credentials,
};
use std::time::Duration;

pub fn configured() -> bool {
    std::env::var("SMTP_URL")
        .ok()
        .is_some_and(|url| !url.trim().is_empty())
}

pub async fn send_otp(to: &str, code: &str) -> Result<(), String> {
    let url = std::env::var("SMTP_URL").map_err(|_| "SMTP_URL is not set".to_string())?;
    let from = std::env::var("SMTP_FROM").unwrap_or_else(|_| default_from(&url));
    let from: Mailbox = from
        .parse()
        .map_err(|_| "SMTP_FROM is not a valid mailbox".to_string())?;
    let to: Mailbox = to
        .parse()
        .map_err(|_| "recipient is not a valid mailbox".to_string())?;
    let email = Message::builder()
        .from(from)
        .to(to)
        .subject("Chainloom verification code")
        .body(format!(
            "Your Chainloom verification code is {code}. It expires in 10 minutes."
        ))
        .map_err(|err| err.to_string())?;
    let mailer = transport(&url)?;
    tokio::time::timeout(Duration::from_secs(15), mailer.send(email))
        .await
        .map_err(|_| "SMTP timed out".to_string())?
        .map_err(|err| err.to_string())?;
    Ok(())
}

fn transport(url: &str) -> Result<AsyncSmtpTransport<Tokio1Executor>, String> {
    let parsed = parse_url(url)?;
    let mut builder = if parsed.tls {
        AsyncSmtpTransport::<Tokio1Executor>::relay(&parsed.host).map_err(|err| err.to_string())?
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&parsed.host)
    };
    builder = builder.port(parsed.port);
    if let (Some(user), Some(pass)) = (parsed.user, parsed.pass) {
        builder = builder.credentials(Credentials::new(user, pass));
    }
    Ok(builder.build())
}

fn default_from(url: &str) -> String {
    parse_url(url)
        .ok()
        .and_then(|parsed| parsed.user)
        .filter(|user| user.contains('@'))
        .unwrap_or_else(|| "chainloom@localhost".into())
}

struct SmtpUrl {
    host: String,
    port: u16,
    user: Option<String>,
    pass: Option<String>,
    tls: bool,
}

fn parse_url(url: &str) -> Result<SmtpUrl, String> {
    let url = url.trim();
    let (tls, rest) = if let Some(rest) = url.strip_prefix("smtps://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("smtp://") {
        (false, rest)
    } else {
        return Err("SMTP_URL must start with smtp:// or smtps://".into());
    };
    let (auth, hostport) = match rest.rsplit_once('@') {
        Some((auth, hostport)) => (Some(auth), hostport),
        None => (None, rest),
    };
    let (user, pass) = match auth {
        Some(auth) => {
            let (user, pass) = auth.split_once(':').unwrap_or((auth, ""));
            (
                Some(percent_decode(user)),
                Some(percent_decode(pass)).filter(|v| !v.is_empty()),
            )
        }
        None => (None, None),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>()
                .map_err(|_| "SMTP_URL port is invalid".to_string())?,
        ),
        None => (hostport.to_string(), if tls { 465 } else { 587 }),
    };
    if host.is_empty() {
        return Err("SMTP_URL host is empty".into());
    }
    Ok(SmtpUrl {
        host,
        port,
        user,
        pass,
        tls,
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(v) = u8::from_str_radix(&value[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_smtp_urls() {
        let parsed = parse_url("smtp://user%40mail.test:p%40ss@127.0.0.1:2525").unwrap();
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.port, 2525);
        assert_eq!(parsed.user.as_deref(), Some("user@mail.test"));
        assert_eq!(parsed.pass.as_deref(), Some("p@ss"));
        assert!(!parsed.tls);
        let tls = parse_url("smtps://mail.example").unwrap();
        assert_eq!(tls.port, 465);
        assert!(tls.tls);
    }
}
