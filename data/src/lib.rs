//! Flashcards' data source: answers the sources `app.contract` declares,
//! in place of `app.ts`.

#![deny(missing_docs)]

use exact_plan::Value;
use exact_runner::{failure::FailureCode, Answer, DataError, DataSource, Outcome, Request, Store};

mod auth;
mod debug;
use serde::Deserialize;
use std::rc::Rc;
use url::Url;

// `API`, `GOOGLE_CLIENT_ID`, `CALLBACK` and `GRANTS`, from `API_BASE_URL`
// and `GOOGLE_IOS_CLIENT_ID` (see build.rs).
include!(concat!(env!("OUT_DIR"), "/api.rs"));

/// The app's data source.
#[derive(Default, Clone, Copy)]
pub struct FlashcardData;

#[derive(Deserialize)]
struct Page {
  data: Vec<Flashcard>,
  /// Cursor for the next page; absent, null or empty on the last.
  after: Option<String>,
}

impl Page {
  /// `FlashcardPage(cards, after)` in app.contract.
  fn to_value(&self) -> Value {
    let after = self.after.as_deref().filter(|a| !a.is_empty());
    Value::record(vec![
      Value::list(self.data.iter().map(Flashcard::to_value).collect()),
      Value::Option(after.map(|a| Rc::new(Value::str(a)))),
    ])
  }
}

#[derive(Deserialize)]
struct Flashcard {
  id: f64,
  title: String,
  content: String,
}

impl Flashcard {
  fn to_value(&self) -> Value {
    Value::record(vec![
      Value::Number(self.id),
      Value::str(&self.title),
      Value::str(&self.content),
    ])
  }
}

/// `{API}/flashcards` with `query` appended, each pair percent-encoded.
fn flashcards_url(query: &[(&str, &str)]) -> Result<String, DataError> {
  let mut url = Url::parse(&format!("{API}/flashcards")).map_err(|e| {
    DataError::Failed(
      FailureCode::Error,
      format!("API_BASE_URL: {e}"),
      String::new(),
    )
  })?;
  url.query_pairs_mut().extend_pairs(query);
  Ok(url.into())
}

/// `GET url` with the kept access token as its bearer.
fn authorized_get(store: &Store, url: &str) -> Result<Answer, DataError> {
  let token = store
    .get(auth::SESSION)
    .ok_or_else(|| auth::fail("unauthorized", "signed out"))?;
  Ok(Answer::Later(
    Request::get(url).header("Authorization", &format!("Bearer {token}")),
  ))
}

impl DataSource for FlashcardData {
  fn query(&mut self, source: &str, _args: &[Value]) -> Result<Value, DataError> {
    match source {
      "loadFlashcards" | "loadMoreFlashcards" => Err(DataError::DeferredAtBake {
        message: "flashcards are fetched at launch".into(),
        warning: false,
      }),
      "session" => Err(DataError::DeferredAtBake {
        message: "the session is kept on the device".into(),
        warning: false,
      }),
      "signIn" | "signOut" => Err(DataError::DeferredAtBake {
        message: "sign-in runs on the device".into(),
        warning: false,
      }),
      _ => Err(DataError::UnknownSource(source.into())),
    }
  }

  fn answer(
    &mut self,
    store: &mut Store,
    source: &str,
    args: &[Value],
  ) -> Result<Answer, DataError> {
    let step = auth::flow_step(store);
    let result = self.answer_inner(store, source, args);
    debug::log(&format!(
      "answer {source} [flow {step} -> {}] => {}",
      auth::flow_step(store),
      debug::result(source, &result)
    ));
    result
  }

  fn parse(
    &mut self,
    store: &mut Store,
    source: &str,
    args: &[Value],
    outcome: Outcome,
  ) -> Result<Answer, DataError> {
    let step = auth::flow_step(store);
    let got = debug::outcome(&outcome);
    let result = self.parse_inner(store, source, args, outcome);
    debug::log(&format!(
      "parse {source} [flow {step} -> {}] got {got} => {}",
      auth::flow_step(store),
      debug::result(source, &result)
    ));
    result
  }

  /// Must equal app.json's `app.id`: a live-replaced module reports this id,
  /// and the binary refuses one whose id differs from its own.
  #[allow(clippy::unnecessary_literal_bound)]
  fn app_id(&self) -> &str {
    "com.assanee.flashcard"
  }

  /// What the app may reach; the module and binary must agree.
  #[allow(clippy::unnecessary_literal_bound)]
  fn grants(&self) -> &str {
    GRANTS
  }
}

impl FlashcardData {
  fn answer_inner(
    &mut self,
    store: &mut Store,
    source: &str,
    args: &[Value],
  ) -> Result<Answer, DataError> {
    match source {
      "session" => Ok(Answer::Now(auth::session_value(
        store.get(auth::SESSION).is_some(),
        "",
      ))),
      "signIn" => auth::reply(auth::start(store)),
      "signOut" => {
        store.forget(auth::SESSION)?;
        Ok(Answer::Now(auth::session_value(false, "")))
      }
      // No `timeout_ms`: Exact refuses a request deadline across the Rust
      // module seam (web, and the dev loop's live-replaced module).
      "loadFlashcards" => authorized_get(store, &flashcards_url(&[("limit", "10")])?),
      // The cursor carries the first page's sort and order: send it alone.
      "loadMoreFlashcards" => {
        let after = args.first().and_then(Value::as_str).unwrap_or_default();
        authorized_get(store, &flashcards_url(&[("after", after)])?)
      }
      _ => self.query(source, args).map(Answer::Now),
    }
  }

  fn parse_inner(
    &mut self,
    store: &mut Store,
    source: &str,
    _: &[Value],
    outcome: Outcome,
  ) -> Result<Answer, DataError> {
    match (source, outcome) {
      ("signIn", outcome) => auth::reply(auth::step(store, outcome)),
      ("loadFlashcards" | "loadMoreFlashcards", Outcome::Response(response))
        if (200..300).contains(&response.status) =>
      {
        let page: Page = serde_json::from_slice(&response.body)
          .map_err(|e| DataError::Failed(FailureCode::Shape, e.to_string(), String::new()))?;
        Ok(Answer::Now(page.to_value()))
      }
      ("loadFlashcards" | "loadMoreFlashcards", Outcome::Response(response)) => {
        Err(auth::api_error(&response))
      }
      ("loadFlashcards" | "loadMoreFlashcards", Outcome::Failed { kind, message }) => Err(
        DataError::Failed(FailureCode::of_kind(kind), message, String::new()),
      ),
      _ => Err(DataError::UnknownSource(source.into())),
    }
  }
}
