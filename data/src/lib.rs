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

/// `{API}/flashcards` with `query` (if any) appended, each pair percent-encoded.
fn flashcards_url(query: &[(&str, &str)]) -> Result<String, DataError> {
  let mut url = Url::parse(&format!("{API}/flashcards")).map_err(|e| {
    DataError::Failed(
      FailureCode::Error,
      format!("API_BASE_URL: {e}"),
      String::new(),
    )
  })?;
  if !query.is_empty() {
    url.query_pairs_mut().extend_pairs(query);
  }
  Ok(url.into())
}

/// `request` with the kept access token as its bearer.
fn authorized(store: &Store, request: Request) -> Result<Answer, DataError> {
  let token = store
    .get(auth::SESSION)
    .ok_or_else(|| auth::fail("unauthorized", "signed out"))?;
  Ok(Answer::Later(
    request.header("Authorization", &format!("Bearer {token}")),
  ))
}

/// `POST {API}/flashcards`' body.
fn create_body(args: &[Value]) -> String {
  let arg = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or_default();
  serde_json::json!({ "title": arg(0), "content": arg(1) }).to_string()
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
      "createFlashcard" => Err(DataError::DeferredAtBake {
        message: "flashcards are saved on the device".into(),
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
      "loadFlashcards" => authorized(store, Request::get(&flashcards_url(&[("limit", "10")])?)),
      // The cursor carries the first page's sort and order: send it alone.
      "loadMoreFlashcards" => {
        let after = args.first().and_then(Value::as_str).unwrap_or_default();
        authorized(store, Request::get(&flashcards_url(&[("after", after)])?))
      }
      "createFlashcard" => authorized(
        store,
        Request::post_json(&flashcards_url(&[])?, &create_body(args)),
      ),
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
      ("createFlashcard", Outcome::Response(response)) if (200..300).contains(&response.status) => {
        let card: Flashcard = serde_json::from_slice(&response.body)
          .map_err(|e| DataError::Failed(FailureCode::Shape, e.to_string(), String::new()))?;
        Ok(Answer::Now(card.to_value()))
      }
      (
        "loadFlashcards" | "loadMoreFlashcards" | "createFlashcard",
        Outcome::Response(response),
      ) => Err(auth::api_error(&response)),
      (
        "loadFlashcards" | "loadMoreFlashcards" | "createFlashcard",
        Outcome::Failed { kind, message },
      ) => Err(DataError::Failed(
        FailureCode::of_kind(kind),
        message,
        String::new(),
      )),
      _ => Err(DataError::UnknownSource(source.into())),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use exact_runner::Response;

  fn response(status: u16, body: &str) -> Outcome {
    Outcome::Response(Response {
      status,
      headers: vec![],
      body: body.as_bytes().to_vec(),
    })
  }

  fn code_of(result: Result<Answer, DataError>) -> String {
    match result {
      Err(DataError::Failed(_, _, code)) => code,
      Err(other) => panic!("{other:?}"),
      Ok(_) => panic!("answered"),
    }
  }

  fn signed_in() -> Store {
    let mut store = Store::new(GRANTS, []);
    store.set(auth::SESSION, "t").unwrap();
    store
  }

  #[test]
  fn create_posts_title_and_content_with_the_bearer() {
    let mut store = signed_in();
    let args = [Value::str("Q"), Value::str("A")];
    let Ok(Answer::Later(request)) = FlashcardData.answer(&mut store, "createFlashcard", &args)
    else {
      panic!("no request");
    };
    assert_eq!(request.method, "POST");
    assert_eq!(request.url, format!("{API}/flashcards"));
    assert!(request
      .headers
      .contains(&("Authorization".into(), "Bearer t".into())));
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body, serde_json::json!({ "title": "Q", "content": "A" }));
  }

  #[test]
  fn create_signed_out_is_unauthorized() {
    let mut store = Store::new(GRANTS, []);
    let args = [Value::str("Q"), Value::str("A")];
    assert_eq!(
      code_of(FlashcardData.answer(&mut store, "createFlashcard", &args)),
      "unauthorized"
    );
  }

  #[test]
  fn create_answers_the_card() {
    let mut store = signed_in();
    let got = FlashcardData.parse(
      &mut store,
      "createFlashcard",
      &[],
      response(
        201,
        r#"{"id":7,"title":"Q","content":"A","created_at":"2026-12-12T10:00:00Z"}"#,
      ),
    );
    let Ok(Answer::Now(value)) = got else {
      panic!("{got:?}")
    };
    let card = Flashcard {
      id: 7.0,
      title: "Q".into(),
      content: "A".into(),
    };
    assert_eq!(value, card.to_value());
  }

  #[test]
  fn create_refusals_keep_the_apis_code() {
    let mut store = signed_in();
    for (status, code) in [
      (400, "validation_error"),
      (413, "payload_too_large"),
      (401, "unauthorized"),
    ] {
      let body = format!(r#"{{"code":"{code}","description":"x"}}"#);
      assert_eq!(
        code_of(FlashcardData.parse(&mut store, "createFlashcard", &[], response(status, &body))),
        code
      );
    }
  }
}
