//! Google sign-in: OAuth code + PKCE in the system browser with the iOS
//! client, then the API's `POST /auth/google` for its access token.
//!
//! One `signIn` call walks three requests: the browser session, Google's
//! token endpoint, the API. The crate is stateless and a response carries
//! no URL, so the step lives in the store under [`FLOW`].

use exact_plan::Value;
use exact_runner::{failure::FailureCode, Answer, DataError, Outcome, Request, Response, Store};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{API, CALLBACK, GOOGLE_CLIENT_ID};

/// The API's access token, kept while signed in.
pub(crate) const SESSION: &str = "flashcard.session";
/// The sign-in in progress: its step, and what the next one needs.
const FLOW: &str = "flashcard.pkce";

const AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN: &str = "https://oauth2.googleapis.com/token";

#[derive(Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
enum Flow {
  /// The browser is open; its callback must carry `state`.
  Browser { verifier: String, state: String },
  /// Google's token endpoint is exchanging the code.
  Token,
  /// The API is exchanging the ID token; a 409 retries once.
  Api { id_token: String, retried: bool },
}

/// The sign-in's current step, for the debug log: `none` when idle.
pub(crate) fn flow_step(store: &Store) -> String {
  match store
    .get(FLOW)
    .and_then(|json| serde_json::from_str::<Flow>(json).ok())
  {
    None => "none".into(),
    Some(Flow::Browser { .. }) => "browser".into(),
    Some(Flow::Token) => "token".into(),
    Some(Flow::Api { retried, .. }) => format!("api(retried={retried})"),
  }
}

/// `Session(signedIn, error)` in app.contract.
pub(crate) fn session_value(signed_in: bool, error: &str) -> Value {
  Value::record(vec![Value::Bool(signed_in), Value::str(error)])
}

/// A sign-in step's result as the reply: a failure becomes a signed-out
/// `Session` naming its code, so the view reads why from the reply whether
/// the step failed at once or later.
pub(crate) fn reply(result: Result<Answer, DataError>) -> Result<Answer, DataError> {
  match result {
    Err(DataError::Failed(kind, _, code)) => {
      let code = if code.is_empty() {
        kind.name().to_string()
      } else {
        code
      };
      Ok(Answer::Now(session_value(false, &code)))
    }
    other => other,
  }
}

/// A failure whose `failure(x).code` is `code`.
pub(crate) fn fail(code: &str, message: impl Into<String>) -> DataError {
  DataError::Failed(FailureCode::Error, message.into(), code.into())
}

/// The API's error, `{code, description}`, as a failure coded the same;
/// `HTTP_<status>` when the body says nothing.
pub(crate) fn api_error(response: &Response) -> DataError {
  #[derive(Deserialize)]
  struct Body {
    code: String,
    #[serde(default)]
    description: String,
  }
  match serde_json::from_slice::<Body>(&response.body) {
    Ok(body) if !body.code.is_empty() => fail(&body.code, body.description),
    _ => fail(
      &format!("HTTP_{}", response.status),
      format!("HTTP {}", response.status),
    ),
  }
}

/// Unpadded base64url (RFC 4648 §5), PKCE's alphabet.
fn base64url(bytes: &[u8]) -> String {
  exact_data::envelope::base64(bytes)
    .trim_end_matches('=')
    .replace('+', "-")
    .replace('/', "_")
}

/// The S256 challenge for `verifier` (RFC 7636 §4.2).
fn challenge(verifier: &str) -> String {
  base64url(&exact_data::crypto::digest(
    exact_data::crypto::Sha::Sha256,
    verifier.as_bytes(),
  ))
}

/// 32 random bytes, base64url: a verifier or a state.
#[cfg(not(target_arch = "wasm32"))]
fn random_token(store: &Store) -> Result<String, DataError> {
  let mut bytes = [0u8; 32];
  exact_data::crypto::random_bytes(store, &mut bytes)?;
  Ok(base64url(&bytes))
}

/// The web's JS target supplies no randomness import, and the API takes
/// only iOS clients: there is no sign-in on the web.
#[cfg(target_arch = "wasm32")]
fn random_token(_: &Store) -> Result<String, DataError> {
  Err(fail("not_configured", "Google sign-in runs on iOS only"))
}

/// Google's authorization URL for this client, callback, state and challenge.
fn authorize_url(client: &str, callback: &str, state: &str, challenge: &str) -> String {
  Url::parse_with_params(
    AUTHORIZE,
    [
      ("client_id", client),
      ("redirect_uri", callback),
      ("response_type", "code"),
      ("scope", "openid email"),
      ("code_challenge", challenge),
      ("code_challenge_method", "S256"),
      ("state", state),
    ],
  )
  .expect("a fixed https URL")
  .into()
}

/// The callback's `code`, once its `state` is the one sent.
fn callback_code(callback: &str, state: &str) -> Result<String, DataError> {
  let url = Url::parse(callback).map_err(|e| fail("callback", e.to_string()))?;
  let get = |key: &str| {
    url
      .query_pairs()
      .find(|(k, _)| k == key)
      .map(|(_, v)| v.into_owned())
  };
  if get("state").as_deref() != Some(state) {
    return Err(fail("callback", "the callback's state is not the one sent"));
  }
  if let Some(error) = get("error") {
    return Err(fail(
      if error == "access_denied" {
        "cancelled"
      } else {
        "google_error"
      },
      error,
    ));
  }
  get("code")
    .filter(|code| !code.is_empty())
    .ok_or_else(|| fail("callback", "the callback carries no code"))
}

/// `POST` of a form to `url`.
fn post_form(url: &str, pairs: &[(&str, &str)]) -> Request {
  let body = url::form_urlencoded::Serializer::new(String::new())
    .extend_pairs(pairs)
    .finish();
  Request {
    headers: vec![(
      "content-type".into(),
      "application/x-www-form-urlencoded".into(),
    )],
    body: body.into_bytes(),
    ..Request::post_json(url, "")
  }
}

fn token_request(code: &str, verifier: &str) -> Request {
  post_form(
    TOKEN,
    &[
      ("grant_type", "authorization_code"),
      ("code", code),
      ("client_id", GOOGLE_CLIENT_ID),
      ("redirect_uri", CALLBACK),
      ("code_verifier", verifier),
    ],
  )
}

fn api_request(id_token: &str) -> Request {
  let body = serde_json::json!({ "id_token": id_token, "client_type": "ios" });
  Request::post_json(&format!("{API}/auth/google"), &body.to_string())
}

fn keep(store: &mut Store, flow: &Flow) -> Result<(), DataError> {
  let json = serde_json::to_string(flow).expect("a flow serializes");
  Ok(store.set(FLOW, &json)?)
}

/// Forget the flow, then fail with `error`.
fn end(store: &mut Store, error: DataError) -> DataError {
  let _ = store.forget(FLOW);
  error
}

/// `signIn()`: open Google's sign-in page.
pub(crate) fn start(store: &mut Store) -> Result<Answer, DataError> {
  if GOOGLE_CLIENT_ID.is_empty() || CALLBACK.is_empty() {
    return Err(fail(
      "not_configured",
      "GOOGLE_IOS_CLIENT_ID is unset or not an iOS client ID",
    ));
  }
  let verifier = random_token(store)?;
  let state = random_token(store)?;
  let url = authorize_url(GOOGLE_CLIENT_ID, CALLBACK, &state, &challenge(&verifier));
  keep(
    store,
    &Flow::Browser {
      verifier,
      state: state.clone(),
    },
  )?;
  Ok(Answer::Later(exact_data::auth::open_auth_session(
    &url, CALLBACK, &state, false,
  )))
}

/// What came back for the flow's current step: the next request, or the
/// signed-in session.
pub(crate) fn step(store: &mut Store, outcome: Outcome) -> Result<Answer, DataError> {
  let flow = store
    .get(FLOW)
    .and_then(|json| serde_json::from_str::<Flow>(json).ok())
    .ok_or_else(|| fail("callback", "no sign-in in progress"))?;
  match flow {
    Flow::Browser { verifier, state } => {
      let callback = match exact_data::auth::reply(&outcome) {
        Ok(url) => url,
        Err((499, message)) => return Err(end(store, fail("cancelled", message))),
        Err((_, message)) => return Err(end(store, fail("auth_session", message))),
      };
      let code = callback_code(&callback, &state).map_err(|e| end(store, e))?;
      keep(store, &Flow::Token)?;
      Ok(Answer::Later(token_request(&code, &verifier)))
    }
    Flow::Token => {
      #[derive(Deserialize)]
      struct Tokens {
        id_token: String,
      }
      let response = ok_response(store, outcome)?;
      if !(200..300).contains(&response.status) {
        let message = String::from_utf8_lossy(&response.body).into_owned();
        return Err(end(store, fail("google_token", message)));
      }
      let tokens: Tokens = serde_json::from_slice(&response.body)
        .map_err(|e| end(store, fail("google_token", e.to_string())))?;
      keep(
        store,
        &Flow::Api {
          id_token: tokens.id_token.clone(),
          retried: false,
        },
      )?;
      Ok(Answer::Later(api_request(&tokens.id_token)))
    }
    Flow::Api { id_token, retried } => {
      #[derive(Deserialize)]
      struct Token {
        access_token: String,
      }
      let response = ok_response(store, outcome)?;
      if response.status == 409 && !retried {
        keep(
          store,
          &Flow::Api {
            id_token: id_token.clone(),
            retried: true,
          },
        )?;
        return Ok(Answer::Later(api_request(&id_token)));
      }
      if !(200..300).contains(&response.status) {
        return Err(end(store, api_error(&response)));
      }
      let token: Token = serde_json::from_slice(&response.body)
        .map_err(|e| end(store, fail("shape", e.to_string())))?;
      let _ = store.forget(FLOW);
      store.set(SESSION, &token.access_token)?;
      Ok(Answer::Now(session_value(true, "")))
    }
  }
}

/// The response, or the failure that ends the flow.
fn ok_response(store: &mut Store, outcome: Outcome) -> Result<Response, DataError> {
  match outcome {
    Outcome::Response(response) => Ok(response),
    Outcome::Failed { kind, message } => Err(end(
      store,
      DataError::Failed(FailureCode::of_kind(kind), message, String::new()),
    )),
    other => Err(end(store, fail("error", other.summary()))),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn challenge_is_rfc_7636s() {
    assert_eq!(
      challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
      "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
  }

  #[test]
  fn the_authorize_url_carries_pkce() {
    let url = Url::parse(&authorize_url("c", "a.b:/cb", "s", "x")).unwrap();
    let pairs: Vec<_> = url.query_pairs().into_owned().collect();
    assert!(pairs.contains(&("redirect_uri".into(), "a.b:/cb".into())));
    assert!(pairs.contains(&("code_challenge_method".into(), "S256".into())));
    assert!(pairs.contains(&("scope".into(), "openid email".into())));
  }

  fn code_of(err: DataError) -> String {
    match err {
      DataError::Failed(_, _, code) => code,
      other => panic!("{other:?}"),
    }
  }

  #[test]
  fn the_callback_gives_its_code_for_the_right_state() {
    assert_eq!(
      callback_code("a.b:/cb?code=abc&state=s", "s").unwrap(),
      "abc"
    );
    assert_eq!(
      code_of(callback_code("a.b:/cb?code=abc&state=t", "s").unwrap_err()),
      "callback"
    );
    assert_eq!(
      code_of(callback_code("a.b:/cb?error=access_denied&state=s", "s").unwrap_err()),
      "cancelled"
    );
  }

  #[test]
  fn api_errors_keep_the_servers_code() {
    let response = |status, body: &str| Response {
      status,
      headers: vec![],
      body: body.as_bytes().to_vec(),
    };
    assert_eq!(
      code_of(api_error(&response(
        400,
        r#"{"code":"email_unverified","description":"x"}"#
      ))),
      "email_unverified"
    );
    assert_eq!(
      code_of(api_error(&response(502, "bad gateway"))),
      "HTTP_502"
    );
  }
}
