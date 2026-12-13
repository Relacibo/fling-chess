//! The GitHub requests a login needs, behind a trait.
//!
//! Four calls: exchange the code for a token, read the user, read the e-mails,
//! resolve a username to its numeric id. The token is only used for the two
//! reads and never stored; [`FakeGitHub`] keeps everything testable without a
//! network.

use std::future::Future;
use std::pin::Pin;

use axum::http::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde::Deserialize;
use serde_json::{json, Value};

/// The User-Agent GitHub asks for; without one the API answers 403.
const USER_AGENT_VALUE: &str = "fling-chess-admin";

const TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
const USER_URL: &str = "https://api.github.com/user";
const EMAILS_URL: &str = "https://api.github.com/user/emails";
const USERS_URL: &str = "https://api.github.com/users";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubUser {
  pub id: u64,
  pub login: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GitHubEmail {
  pub email: String,
  #[serde(default)]
  pub verified: bool,
}

/// One GitHub answer; boxed so the trait needs no `async_trait` dependency.
pub type Answer<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'static>>;

/// The GitHub calls of a login. A fake implementation keeps the session and the
/// e-mail binding testable without a network.
pub trait GitHub: Send + Sync {
  fn exchange_code(&self, code: String) -> Answer<String>;
  fn user(&self, token: String) -> Answer<GitHubUser>;
  fn emails(&self, token: String) -> Answer<Vec<GitHubEmail>>;
  fn user_by_login(&self, login: String) -> Answer<GitHubUser>;
}

pub struct HttpGitHub {
  client: reqwest::Client,
  client_id: String,
  client_secret: String,
}

impl HttpGitHub {
  /// The secret stays inside the client: nothing else ever sees it.
  pub fn new(client_id: &str, client_secret: &str) -> HttpGitHub {
    // a hanging GitHub must not hang the login callback forever
    let client = reqwest::Client::builder()
      .user_agent(USER_AGENT_VALUE)
      .connect_timeout(std::time::Duration::from_secs(5))
      .timeout(std::time::Duration::from_secs(15))
      .build()
      .unwrap_or_default();
    HttpGitHub {
      client,
      client_id: client_id.to_string(),
      client_secret: client_secret.to_string(),
    }
  }
}

fn api_get(client: &reqwest::Client, url: &str, token: &str) -> reqwest::RequestBuilder {
  client
    .get(url)
    .header(AUTHORIZATION, format!("Bearer {token}"))
    .header(ACCEPT, "application/vnd.github+json")
    .header(USER_AGENT, USER_AGENT_VALUE)
}

impl GitHub for HttpGitHub {
  fn exchange_code(&self, code: String) -> Answer<String> {
    let client = self.client.clone();
    let client_id = self.client_id.clone();
    let client_secret = self.client_secret.clone();
    Box::pin(async move {
      let response = client
        .post(TOKEN_URL)
        .header(ACCEPT, "application/json")
        .header(USER_AGENT, USER_AGENT_VALUE)
        .json(&json!({
          "client_id": client_id,
          "client_secret": client_secret,
          "code": code,
        }))
        .send()
        .await
        .map_err(|error| error.to_string())?;
      let status = response.status();
      let body: Value = response.json().await.map_err(|error| error.to_string())?;
      if !status.is_success() {
        return Err(format!("GitHub-Token: HTTP {status}"));
      }
      match body.get("access_token").and_then(Value::as_str) {
        Some(token) if !token.is_empty() => Ok(token.to_string()),
        _ => Err(format!(
          "GitHub-Token: {}",
          body
            .get("error_description")
            .or_else(|| body.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("kein access_token")
        )),
      }
    })
  }

  fn user(&self, token: String) -> Answer<GitHubUser> {
    let client = self.client.clone();
    Box::pin(async move {
      let response = api_get(&client, USER_URL, &token)
        .send()
        .await
        .map_err(|error| error.to_string())?;
      let status = response.status();
      if !status.is_success() {
        return Err(format!("GitHub-Benutzer: HTTP {status}"));
      }
      let body: Value = response.json().await.map_err(|error| error.to_string())?;
      parse_user(&body)
    })
  }

  fn emails(&self, token: String) -> Answer<Vec<GitHubEmail>> {
    let client = self.client.clone();
    Box::pin(async move {
      let response = api_get(&client, EMAILS_URL, &token)
        .send()
        .await
        .map_err(|error| error.to_string())?;
      let status = response.status();
      if !status.is_success() {
        return Err(format!("GitHub-E-Mails: HTTP {status}"));
      }
      response.json().await.map_err(|error| error.to_string())
    })
  }

  fn user_by_login(&self, login: String) -> Answer<GitHubUser> {
    let client = self.client.clone();
    Box::pin(async move {
      let url = format!("{USERS_URL}/{login}");
      let response = client
        .get(url)
        .header(ACCEPT, "application/vnd.github+json")
        .header(USER_AGENT, USER_AGENT_VALUE)
        .send()
        .await
        .map_err(|error| error.to_string())?;
      let status = response.status();
      if status == reqwest::StatusCode::NOT_FOUND {
        return Err("diesen GitHub-Benutzer gibt es nicht".to_string());
      }
      if !status.is_success() {
        return Err(format!("GitHub-Benutzer: HTTP {status}"));
      }
      let body: Value = response.json().await.map_err(|error| error.to_string())?;
      parse_user(&body)
    })
  }
}

fn parse_user(body: &Value) -> Result<GitHubUser, String> {
  let id = body
    .get("id")
    .and_then(Value::as_u64)
    .ok_or_else(|| "GitHub-Benutzer ohne id".to_string())?;
  let login = body
    .get("login")
    .and_then(Value::as_str)
    .filter(|login| !login.is_empty())
    .ok_or_else(|| "GitHub-Benutzer ohne login".to_string())?;
  Ok(GitHubUser {
    id,
    login: login.to_string(),
  })
}

/// The verified addresses out of `/user/emails`. Unverified entries are
/// dropped here and nowhere else, so no later check has to remember it.
pub fn verified_emails(emails: &[GitHubEmail]) -> Vec<String> {
  emails
    .iter()
    .filter(|entry| entry.verified && !entry.email.is_empty())
    .map(|entry| entry.email.clone())
    .collect()
}

/// A stand-in for GitHub. Tests push the answers they need.
#[cfg(test)]
#[derive(Default)]
pub struct FakeGitHub {
  pub token: Option<String>,
  /// Answer of `/user/emails`.
  pub emails: Vec<GitHubEmail>,
  /// Known logins for `/users/<login>`.
  pub users: std::sync::Mutex<std::collections::HashMap<String, GitHubUser>>,
  /// `/user` answers with this id and login.
  pub me: Option<GitHubUser>,
}

#[cfg(test)]
impl GitHub for FakeGitHub {
  fn exchange_code(&self, _code: String) -> Answer<String> {
    let token = self.token.clone();
    Box::pin(async move { token.ok_or_else(|| "kein Token".to_string()) })
  }

  fn user(&self, _token: String) -> Answer<GitHubUser> {
    let me = self.me.clone();
    Box::pin(async move { me.ok_or_else(|| "kein Benutzer".to_string()) })
  }

  fn emails(&self, _token: String) -> Answer<Vec<GitHubEmail>> {
    let emails = self.emails.clone();
    Box::pin(async move { Ok(emails) })
  }

  fn user_by_login(&self, login: String) -> Answer<GitHubUser> {
    let user = self.users.lock().unwrap().get(&login).cloned();
    Box::pin(async move { user.ok_or_else(|| "unbekannt".to_string()) })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_verified_emails_count() {
    let emails = vec![
      GitHubEmail {
        email: "chef@example.org".to_string(),
        verified: true,
      },
      GitHubEmail {
        email: "falsch@example.org".to_string(),
        verified: false,
      },
      GitHubEmail {
        email: String::new(),
        verified: true,
      },
    ];
    assert_eq!(verified_emails(&emails), vec!["chef@example.org"]);
  }
}
