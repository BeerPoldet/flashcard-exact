//! Writes `OUT_DIR/api.rs`: the flashcards server's origin (`API`), Google's
//! iOS OAuth client (`GOOGLE_CLIENT_ID`, `CALLBACK`) and the grants that admit
//! them (`GRANTS`), fixed at build.
//!
//! `API_BASE_URL` and `GOOGLE_IOS_CLIENT_ID` come from the environment, then
//! `.env.local`, then `.env` beside app.json (Exact's order for `app.ts`
//! settings). Both ship in the app, so neither is a secret.

use std::path::{Path, PathBuf};

const DEFAULT_API: &str = "http://localhost:3000";

/// `<key>=…` from a dotenv file, quotes trimmed.
fn from_file(path: &Path, key: &str) -> Option<String> {
  let prefix = format!("{key}=");
  std::fs::read_to_string(path)
    .ok()?
    .lines()
    .find_map(|line| {
      let value = line.trim().strip_prefix(&prefix)?.trim();
      Some(value.trim_matches(|c| c == '"' || c == '\'').to_string())
    })
}

/// `key` from the environment, then the dotenv files; empty is absent.
fn setting(files: &[PathBuf], key: &str) -> Option<String> {
  println!("cargo:rerun-if-env-changed={key}");
  std::env::var(key)
    .ok()
    .or_else(|| files.iter().find_map(|file| from_file(file, key)))
    .filter(|value| !value.is_empty())
}

fn main() {
  let app = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("..");
  let files = [app.join(".env.local"), app.join(".env")];
  for file in &files {
    println!("cargo:rerun-if-changed={}", file.display());
  }
  let api = setting(&files, "API_BASE_URL").unwrap_or_else(|| DEFAULT_API.into());
  let api = api.trim_end_matches('/');
  let client = setting(&files, "GOOGLE_IOS_CLIENT_ID").unwrap_or_default();
  // An iOS client's redirect is its reversed ID: `<n>-<x>.apps.googleusercontent.com`
  // becomes `com.googleusercontent.apps.<n>-<x>:/oauth2redirect`.
  let callback = match client.strip_suffix(".apps.googleusercontent.com") {
    Some(id) => format!("com.googleusercontent.apps.{id}:/oauth2redirect"),
    None => String::new(),
  };
  let mut grants = vec![
    format!("net.fetch {api}"),
    "secret.keep flashcard.session".into(),
    "secret.keep flashcard.pkce".into(),
  ];
  if !callback.is_empty() {
    grants.extend([
      "net.fetch https://oauth2.googleapis.com".into(),
      "auth.session https://accounts.google.com".into(),
      format!("auth.callback {callback}"),
    ]);
  }
  let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("api.rs");
  std::fs::write(
    out,
    format!(
      "/// The flashcards server's origin (`API_BASE_URL`).\nconst API: &str = {api:?};\n\
       /// Google's iOS OAuth client (`GOOGLE_IOS_CLIENT_ID`); empty when unset.\n\
       const GOOGLE_CLIENT_ID: &str = {client:?};\n\
       /// The client's redirect, its reversed ID; empty when unset.\nconst CALLBACK: &str = {callback:?};\n\
       /// What the app may reach: the server, Google, and the kept session.\n\
       const GRANTS: &str = {:?};\n",
      grants.join("\n")
    ),
  )
  .unwrap();
}
