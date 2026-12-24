// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Why a connection or a transfer failed, in words: a message for each reason
//! code the FTPS and SFTP clients give, and the server's or the system's own
//! words when there are any. Those go to the screen only, never to the log.

use xspace_upload::{check, sftp};

use crate::context::Ctx;

/// The reason as a clause, to follow "Couldn't log in to Shutterstock: ", or
/// with `logged_in`, "Logged in to Shutterstock, but its folder couldn't be
/// read: ".
pub fn clause(ctx: &Ctx, error: &check::Error, logged_in: bool) -> String {
    let m = &ctx.msgs;
    // A server that takes no password for the account isn't refusing this one.
    if let check::Error::Sftp(sftp::Error::Login(methods)) = error
        && !methods.is_empty()
        && !methods.split(',').any(|method| method == "password")
    {
        return m.fmt("net.reason.no_password_login", &[("methods", methods)]);
    }
    let reason = error.reason();
    // After the login, these happen on the FTPS data connection that carries
    // the listing, not on the way to the server or with a file.
    if logged_in && matches!(reason, "connect" | "certificate" | "transfer") {
        return m.get(&format!("net.reason.listing.{reason}")).to_string();
    }
    m.get(&format!("net.reason.{reason}")).to_string()
}

/// The server's words, or the system's, for a line under the reason.
pub fn detail(error: &check::Error) -> Option<String> {
    let detail = match error {
        // The reply as servers write it, with its code.
        check::Error::Ftps(err) => match err.reply() {
            Some(reply) => Some(format!("{} {}", reply.code, reply.text)),
            None => err.detail(),
        },
        // The methods are in the clause, and the keys get lines of their own.
        check::Error::Sftp(sftp::Error::Login(_) | sftp::Error::HostKeyChanged { .. }) => None,
        _ => error.detail(),
    }?;
    // A reply can span lines, and the line under the reason is one.
    let text = detail
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use std::io;

    use xspace_upload::{ftps, sftp::Status};

    use super::*;

    fn every_error() -> Vec<check::Error> {
        let io = || io::Error::other("x");
        let reply = || ftps::Reply {
            code: 550,
            text: "No".into(),
        };
        let status = || Status {
            code: 4,
            text: "Failure".into(),
        };
        let ftps = [
            ftps::Error::BadArgument,
            ftps::Error::Connect(io()),
            ftps::Error::Timeout,
            ftps::Error::Network(io()),
            ftps::Error::Protocol,
            ftps::Error::NoTls(reply()),
            ftps::Error::Certificate("x".into()),
            ftps::Error::Tls("x".into()),
            ftps::Error::Login(reply()),
            ftps::Error::Unavailable(reply()),
            ftps::Error::Refused(reply()),
            ftps::Error::Transfer(reply()),
            ftps::Error::Unconfirmed("timeout"),
            ftps::Error::Stalled,
            ftps::Error::Source(io()),
            ftps::Error::Changed,
            ftps::Error::Broken,
        ];
        let sftp = [
            sftp::Error::BadArgument,
            sftp::Error::Connect(io()),
            sftp::Error::Timeout,
            sftp::Error::Network("x".into()),
            sftp::Error::Protocol,
            sftp::Error::Ssh("x".into()),
            sftp::Error::HostKeyChanged {
                shown: "SHA256:a".into(),
                recorded: None,
            },
            sftp::Error::KnownHosts(io()),
            sftp::Error::Login("password".into()),
            sftp::Error::Login("publickey".into()),
            sftp::Error::NoSftp,
            sftp::Error::Refused(status()),
            sftp::Error::Transfer(status()),
            sftp::Error::Unconfirmed("timeout"),
            sftp::Error::Stalled,
            sftp::Error::Source(io()),
            sftp::Error::Changed,
            sftp::Error::Broken,
        ];
        ftps.into_iter()
            .map(check::Error::Ftps)
            .chain(sftp.into_iter().map(check::Error::Sftp))
            .chain([
                check::Error::Roots("x".into()),
                check::Error::Internal,
                check::Error::Failing,
            ])
            .collect()
    }

    #[test]
    fn every_reason_has_a_message_in_both_languages() {
        for locale in ["en_US", "id_ID"] {
            let ctx = Ctx::new(None, Some(locale.into()), None);
            for error in every_error() {
                for logged_in in [false, true] {
                    let text = clause(&ctx, &error, logged_in);
                    assert!(
                        !text.starts_with("net.") && !text.contains('{'),
                        "{locale} {error:?}: {text}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_server_that_takes_no_password_isnt_said_to_refuse_it() {
        let ctx = Ctx::new(None, Some("en_US".into()), None);
        let wrong = check::Error::Sftp(sftp::Error::Login("publickey,password".into()));
        assert_eq!(
            clause(&ctx, &wrong, false),
            "the username or password was refused"
        );
        assert_eq!(detail(&wrong), None);
        let other = check::Error::Sftp(sftp::Error::Login("publickey,keyboard-interactive".into()));
        assert_eq!(
            clause(&ctx, &other, false),
            "XSpace logs in with a password, and this server asks for publickey,keyboard-interactive"
        );
    }

    #[test]
    fn what_fails_with_the_listing_isnt_blamed_on_a_file_or_the_server() {
        let ctx = Ctx::new(None, Some("en_US".into()), None);
        let cut = check::Error::Ftps(ftps::Error::Transfer(ftps::Reply {
            code: 426,
            text: "Connection closed".into(),
        }));
        assert_eq!(clause(&ctx, &cut, true), "the listing didn't finish");
        assert_eq!(clause(&ctx, &cut, false), "the server didn't take the file");
        let blocked = check::Error::Ftps(ftps::Error::Connect(io::ErrorKind::TimedOut.into()));
        assert_eq!(
            clause(&ctx, &blocked, true),
            "the connection for the listing couldn't be opened, which a firewall may block"
        );
        assert_eq!(
            clause(&ctx, &blocked, false),
            "the server couldn't be reached"
        );
    }

    #[test]
    fn an_ftp_reply_shows_on_one_line_with_its_code() {
        let error = check::Error::Ftps(ftps::Error::Login(ftps::Reply {
            code: 530,
            text: "Login incorrect.".into(),
        }));
        assert_eq!(detail(&error).as_deref(), Some("530 Login incorrect."));
        let long = check::Error::Ftps(ftps::Error::Unavailable(ftps::Reply {
            code: 421,
            text: "Too many users.\n Try again later.".into(),
        }));
        assert_eq!(
            detail(&long).as_deref(),
            Some("421 Too many users. Try again later.")
        );
        assert_eq!(detail(&check::Error::Ftps(ftps::Error::Timeout)), None);
        assert_eq!(detail(&check::Error::Internal), None);
    }
}
