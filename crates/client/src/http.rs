use std::{env, sync::OnceLock, time::Duration};

use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{
    blocking::Client as HttpClient,
    header::{HeaderValue, AUTHORIZATION},
    redirect::Policy,
    Url,
};
use serde::{Deserialize, Serialize};

static HTTP_CLIENT: OnceLock<Result<HttpClient, String>> = OnceLock::new();

pub struct Client {
    http: HttpClient,
    base_url: Url,
    authorization: HeaderValue,
}

impl Client {
    pub fn from_env() -> Result<Self, String> {
        let url = match env::var("VEXEL_URL") {
            Ok(url) => url,
            Err(env::VarError::NotPresent) => "http://localhost:3000".into(),
            Err(error) => return Err(format!("Cannot read VEXEL_URL: {error}")),
        };
        let base_url = parse_base_url(&url)?;
        let token = env::var("VEXEL_TOKEN").map_err(|_| "VEXEL_TOKEN must be set".to_string())?;
        if token.trim().is_empty() {
            return Err("VEXEL_TOKEN must not be empty".into());
        }
        let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| "VEXEL_TOKEN contains invalid header characters".to_string())?;
        authorization.set_sensitive(true);
        // Pool connections, not credentials. Re-read URL and token for each Client.
        let http = HTTP_CLIENT
            .get_or_init(|| {
                HttpClient::builder()
                    .redirect(Policy::none())
                    .connect_timeout(Duration::from_secs(10))
                    .timeout(Duration::from_secs(120))
                    .build()
                    .map_err(|error| format!("Cannot create HTTP client: {error}"))
            })
            .clone()?;
        Ok(Self {
            http,
            base_url,
            authorization,
        })
    }

    pub fn transcribe(&self, wav: Vec<u8>) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Transcript {
            text: String,
        }
        let response = self
            .http
            .post(self.endpoint("api/transcribe")?)
            .header(AUTHORIZATION, self.authorization.clone())
            .header(reqwest::header::CONTENT_TYPE, "audio/wav")
            .body(wav)
            .send()
            .map_err(|error| format!("Transcription request failed: {error}"))?;
        check_response(response)?
            .json::<Transcript>()
            .map(|result| result.text)
            .map_err(|error| format!("Invalid transcription response: {error}"))
    }

    pub fn plan(
        &self,
        task: &str,
        jpeg: &[u8],
        history: &[String],
    ) -> Result<vexel_agent::Action, String> {
        let response = self
            .http
            .post(self.endpoint("api/plan")?)
            .header(AUTHORIZATION, self.authorization.clone())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(plan_body(task, jpeg, history)?)
            .send()
            .map_err(|error| format!("Planning request failed: {error}"))?;
        check_response(response)?
            .json()
            .map_err(|error| format!("Invalid planning response: {error}"))
    }

    fn endpoint(&self, path: &str) -> Result<Url, String> {
        self.base_url
            .join(path)
            .map_err(|error| format!("Invalid API endpoint: {error}"))
    }
}

fn plan_body(task: &str, jpeg: &[u8], history: &[String]) -> Result<Vec<u8>, String> {
    #[derive(Serialize)]
    struct Metadata<'a> {
        task: &'a str,
        history: &'a [String],
    }
    let mut body = serde_json::to_vec(&Metadata { task, history })
        .map_err(|error| format!("Cannot serialize planning request: {error}"))?;
    body.pop(); // Replace the metadata object's closing brace with the image field.
    let image_len = base64::encoded_len(jpeg.len(), true)
        .ok_or_else(|| "Planning image is too large".to_string())?;
    body.reserve(image_len + 13);
    body.extend_from_slice(b",\"image\":\"");
    let start = body.len();
    body.resize(start + image_len, 0);
    // Base64's alphabet needs no JSON escaping. Encode into the final request body
    // rather than allocating an image String and scanning/copying it with serde.
    STANDARD
        .encode_slice(jpeg, &mut body[start..])
        .map_err(|error| format!("Cannot encode planning image: {error}"))?;
    body.extend_from_slice(b"\"}");
    Ok(body)
}

fn parse_base_url(value: &str) -> Result<Url, String> {
    let mut url = Url::parse(value).map_err(|error| format!("Invalid VEXEL_URL: {error}"))?;
    let loopback = match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err("VEXEL_URL must have a host".into()),
    };
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err("VEXEL_URL must use HTTPS, except HTTP on loopback addresses".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("VEXEL_URL must not contain credentials; use VEXEL_TOKEN".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("VEXEL_URL must not contain a query or fragment".into());
    }
    if !url.path().ends_with('/') {
        url.set_path(&format!("{}/", url.path()));
    }
    Ok(url)
}

fn check_response(
    response: reqwest::blocking::Response,
) -> Result<reqwest::blocking::Response, String> {
    if !response.status().is_success() {
        return Err(format!("Vexel server returned HTTP {}", response.status()));
    }
    Ok(response)
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
