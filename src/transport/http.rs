use reqwest::Certificate;
use tracing::Instrument;
use url::Url;

use crate::{Map, submitter::Batch};

use super::Transport;

#[derive(Clone)]
pub(crate) struct ReqwestTransport {
    host: Url,
    timeout: std::time::Duration,
    client: reqwest::Client,
}
impl ReqwestTransport {
    #[tracing::instrument(err)]
    pub(crate) fn new(
        host: Url,
        timeout: std::time::Duration,
        certificates: Option<Certificate>,
        proxy: Option<Url>,
    ) -> Result<Self, ReqwestTransportError> {
        let mut builder = reqwest::ClientBuilder::new();

        if let Some(cert) = certificates {
            builder = builder.add_root_certificate(cert);
        }

        if let Some(proxy) = proxy {
            builder = builder.proxy(reqwest::Proxy::all(proxy.clone())?);
        }

        Ok(ReqwestTransport {
            host,
            client: builder.build()?,
            timeout,
        })
    }
}

impl Transport for ReqwestTransport {
    type Error = ReqwestTransportError;

    #[tracing::instrument(skip_all, ret(level = tracing::Level::TRACE))]
    async fn submit(&mut self, batch: Batch<'_>) -> Result<(), Self::Error> {
        let mut url = self.host.clone();
        url.set_path("/events/batch");

        let span = tracing::debug_span!(
            "submission",
            url.full = %url,
            http.response.status_code = tracing::field::Empty,
        );

        let resp = self
            .client
            .post(url)
            .timeout(self.timeout)
            .json(&batch)
            .send()
            .instrument(span.clone())
            .await?;

        span.record("http.response.status_code", resp.status().as_u16());

        if resp.status().is_success() {
            return Ok(());
        }

        Err(Self::Error::Response(Box::new(resp)))
    }

    #[tracing::instrument(skip_all, ret(level = tracing::Level::TRACE))]
    async fn checkin(
        &self,
        session_properties: Map,
    ) -> Result<crate::checkin::Checkin, Self::Error> {
        let mut url = self.host.clone();
        url.set_path("/check-in");

        let span = tracing::debug_span!(
            "check-in",
            url.full = %url,
            http.response.status_code = tracing::field::Empty,
        );

        let res = self
            .client
            .post(url.clone())
            .json(&session_properties)
            .timeout(self.timeout)
            .send()
            .instrument(span.clone())
            .await;

        match res {
            Ok(resp) => {
                span.record("http.response.status_code", resp.status().as_u16());
                Ok(resp.json().instrument(span).await?)
            }
            Err(err) => {
                tracing::debug!("Failed to check in with `{url}`, continuing");
                Err(err)?
            }
        }
    }
}

#[derive(thiserror::Error, Debug)]
pub enum ReqwestTransportError {
    #[error(transparent)]
    Reqwest(#[from] reqwest::Error),

    #[error("Error with our request: {0:?}")]
    Response(Box<reqwest::Response>),

    #[error(transparent)]
    Serde(#[from] serde_json::Error),
}
