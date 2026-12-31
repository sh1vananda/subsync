use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use ureq::Agent;

pub const DEFAULT_PORT: u16 = 8080;

pub struct Player {
    agent: Agent,
    base_url: String,
    authorization: String,
}

impl Player {
    pub fn new(port: u16, password: &str) -> Result<Self> {
        ensure!(port != 0, "Enter a VLC port between 1 and 65535.");
        ensure!(
            !password.is_empty(),
            "Enter the password set in VLC's Lua HTTP preferences."
        );
        let config = Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(3)))
            .build();
        Ok(Self {
            agent: config.into(),
            base_url: format!("http://127.0.0.1:{port}/requests/"),
            authorization: format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!(":{password}"))
            ),
        })
    }

    pub fn current_movie(&self) -> Result<PathBuf> {
        self.current_item().map(|(_, path)| path)
    }

    pub fn apply_delay(&self, media: &Path, offset_ms: i64) -> Result<()> {
        ensure!(
            offset_ms.unsigned_abs() <= 359_999_999_999,
            "Enter an offset within the supported timestamp range."
        );
        let (id, movie) = self.current_item()?;
        let expected = media
            .canonicalize()
            .context("Could not resolve the selected movie.")?;
        let playing = movie
            .canonicalize()
            .context("Could not resolve the movie playing in VLC.")?;
        ensure!(
            playing == expected,
            "VLC is playing a different movie. Use the movie playing in VLC or open the selected one in VLC."
        );
        let seconds = offset_ms as f64 / 1000.0;
        let status = self.request(&format!("status.json?command=subdelay&val={seconds:.3}"))?;
        ensure!(
            current_id(&status)? == id,
            "The movie changed in VLC. Check the current movie before applying again."
        );
        let delay = status["subtitledelay"]
            .as_f64()
            .context("VLC did not report a subtitle delay.")?;
        ensure!(
            (seconds - delay).abs() < 0.002,
            "VLC reported a different subtitle delay ({delay:.3} s)."
        );
        Ok(())
    }

    fn current_item(&self) -> Result<(i64, PathBuf)> {
        let id = current_id(&self.request("status.json")?)?;
        let playlist = self.request("playlist.json")?;
        let uri = find_uri(&playlist, id)
            .context("Could not identify the current movie in VLC's playlist.")?;
        Ok((id, file_path(uri)?))
    }

    fn request(&self, endpoint: &str) -> Result<Value> {
        let response = self
            .agent
            .get(format!("{}{endpoint}", self.base_url))
            .header("Authorization", &self.authorization)
            .call();
        let mut response = match response {
            Ok(response) => response,
            Err(ureq::Error::StatusCode(401 | 403)) => {
                bail!("VLC rejected the password. Use the password in VLC's Lua HTTP preferences.")
            }
            Err(ureq::Error::StatusCode(status)) => {
                bail!("The VLC Web interface returned HTTP {status}. Check the port in Subsync.")
            }
            Err(_) => bail!(
                "Could not reach VLC. Open VLC and enable its Web interface, then check the port."
            ),
        };
        let body = response
            .body_mut()
            .read_to_string()
            .context("Could not read VLC's response.")?;
        serde_json::from_str(&body).context("The local Web interface did not return VLC JSON.")
    }
}

fn current_id(status: &Value) -> Result<i64> {
    number(&status["currentplid"])
        .filter(|id| *id >= 0)
        .context("Start or pause a local movie in VLC first.")
}

fn number(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

fn find_uri(entry: &Value, id: i64) -> Option<&str> {
    if number(&entry["id"]) == Some(id) {
        return entry["uri"].as_str();
    }
    entry["children"]
        .as_array()?
        .iter()
        .find_map(|entry| find_uri(entry, id))
}

fn file_path(uri: &str) -> Result<PathBuf> {
    let name = uri
        .strip_prefix("file://")
        .context("VLC is playing a stream. Choose a local movie file.")?;
    let (host, path) = name
        .split_once('/')
        .context("Invalid movie path from VLC.")?;
    let path = percent_decode_str(path)
        .decode_utf8()
        .context("Invalid text in VLC's movie path.")?;
    let is_local = host.is_empty() || host.eq_ignore_ascii_case("localhost");
    let path = if cfg!(windows) {
        let path = path.replace('/', "\\");
        if is_local {
            path
        } else {
            format!("\\\\{host}\\{path}")
        }
    } else {
        ensure!(is_local, "VLC is playing a remote file.");
        format!("/{path}")
    };
    let path = PathBuf::from(path);
    ensure!(
        path.is_absolute(),
        "VLC did not return an absolute movie path."
    );
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_the_playing_item_in_a_nested_playlist() {
        let uri = if cfg!(windows) {
            "file:///C:/My%20Film%20%231.mkv"
        } else {
            "file:///My%20Film%20%231.mkv"
        };
        let list =
            serde_json::json!({"id":"0","children":[{"id":"1","children":[{"id":"6","uri":uri}]}]});
        let path = file_path(find_uri(&list, 6).unwrap()).unwrap();
        assert_eq!(path.file_name().unwrap(), "My Film #1.mkv");
        assert!(file_path("https://example.com/movie.mkv").is_err());
    }
}
