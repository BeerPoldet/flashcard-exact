//! Temporary debug log for the sign-in flow. Read it with
//! `xcrun simctl spawn booted log show --last 10m --predicate 'eventMessage CONTAINS "[flashcard]"'`.
//! Logs statuses and answers, never a token or a body.

use exact_runner::{Answer, DataError, Outcome};

/// One line to the system log (`syslog(3)`, which Darwin sends to the unified log).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn log(line: &str) {
  let Ok(text) = std::ffi::CString::new(format!("[flashcard] {line}")) else {
    return;
  };
  // SAFETY: a constant format string and one NUL-terminated argument.
  unsafe { libc::syslog(libc::LOG_NOTICE, c"%s".as_ptr(), text.as_ptr()) };
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn log(_: &str) {}

/// What came back, without its body.
pub(crate) fn outcome(outcome: &Outcome) -> String {
  match outcome {
    Outcome::Response(r) => format!("HTTP {} ({} bytes)", r.status, r.body.len()),
    Outcome::Failed { kind, message } => format!("failed {kind:?}: {message}"),
    other => other.summary(),
  }
}

/// What was answered: a request's method and URL without its query, the
/// session's value, or the error.
pub(crate) fn result(source: &str, result: &Result<Answer, DataError>) -> String {
  match result {
    Ok(Answer::Now(_)) if source.starts_with("load") => "Now(page)".into(),
    Ok(Answer::Now(_)) if source == "createFlashcard" => "Now(card)".into(),
    Ok(Answer::Now(value)) => format!("Now({value:?})"),
    Ok(Answer::Later(request)) => {
      let url = request.url.split('?').next().unwrap_or_default();
      format!("Later({} {url})", request.method)
    }
    Err(error) => format!("Err({error:?})"),
  }
}
