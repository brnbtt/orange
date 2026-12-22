//! Client version rows in the session table, under their own partition. A
//! relay that predates them rewrites whole profile rows, so columns added there
//! would not survive a rollback.

use super::*;
use crate::versions::{Seen, Version};
use reqwest::{Method, StatusCode};
use serde_json::json;

const CLIENT_PARTITION: &str = "client";
/// Not a Discord id, so it can never collide with an account's row.
const START_KEY: &str = "collecting-since";

#[derive(Deserialize)]
struct ClientRow {
    #[serde(rename = "Version")]
    version: String,
    #[serde(rename = "LastSeenDay")]
    last_seen_day: String,
}

/// Row addresses contain the account id, and reqwest prints the address.
fn anonymous(error: reqwest::Error) -> reqwest::Error {
    error.without_url()
}

impl TableStore {
    #[cfg(test)]
    pub(crate) fn for_test(endpoint: &str) -> Self {
        Self {
            account: "test".into(),
            endpoint: endpoint.into(),
            key: "a2V5".into(),
            table: "sessions".into(),
            http: reqwest::Client::new(),
        }
    }

    fn client_path(&self, key: &str) -> String {
        format!(
            "{}(PartitionKey='{CLIENT_PARTITION}',RowKey='{key}')",
            self.table
        )
    }

    /// Remember the first day of collection. Later calls change nothing.
    pub(crate) async fn start_client_versions(&self, day: u64) -> Result<()> {
        let response = self
            .request(Method::POST, &self.table)?
            .json(&json!({
                "PartitionKey": CLIENT_PARTITION,
                "RowKey": START_KEY,
                "Since": day.to_string(),
            }))
            .send()
            .await
            .map_err(anonymous)?;
        if response.status() != StatusCode::CONFLICT {
            response.error_for_status().map_err(anonymous)?;
        }
        Ok(())
    }

    /// A row this relay cannot parse counts as absent, so the next write repairs
    /// it. A failed read does not: that could replace a newer version.
    pub(crate) async fn get_client_version(&self, account: &str) -> Result<Option<Seen>> {
        let response = self
            .request(Method::GET, &self.client_path(account))?
            .send()
            .await
            .map_err(anonymous)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let body = response
            .error_for_status()
            .map_err(anonymous)?
            .bytes()
            .await
            .map_err(anonymous)?;
        let row = serde_json::from_slice::<ClientRow>(&body).ok();
        Ok(row.and_then(|row| {
            Some(Seen {
                version: Version::parse(&row.version)?,
                day: row.last_seen_day.parse().ok()?,
            })
        }))
    }

    pub(crate) async fn put_client_version(&self, account: &str, seen: Seen) -> Result<()> {
        self.request(Method::PUT, &self.client_path(account))?
            .json(&json!({
                "PartitionKey": CLIENT_PARTITION,
                "RowKey": account,
                "Version": seen.version.to_string(),
                "LastSeenDay": seen.day.to_string(),
            }))
            .send()
            .await
            .map_err(anonymous)?
            .error_for_status()
            .map_err(anonymous)?;
        Ok(())
    }
}
