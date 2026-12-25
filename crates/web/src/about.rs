//! What the web interface is, and the licences it is distributed under, for
//! the console to show.

use std::sync::OnceLock;

use seedling_licences::{INFRASTRUCTURE, LICENCE, NOTICE, PUBLISHER, SOURCE, listing};
use serde_json::{Value, json};

use crate::own_method::reply;

/// The response to an `/about` request, ready to write.
///
/// Every part of it is settled when the web interface is built, and the
/// listing in it runs to a megabyte and more, so it is built and serialised
/// once however many times it is asked for.
// spec: WEB#about
pub fn about() -> &'static str {
    static RESPONSE: OnceLock<String> = OnceLock::new();
    RESPONSE.get_or_init(|| response().to_string())
}

/// The response as one JSON object.
// spec: WEB#about
fn response() -> Value {
    reply(Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "source": SOURCE,
        "publisher": PUBLISHER,
        "notice": NOTICE,
        "licence": LICENCE,
        "infrastructure": INFRASTRUCTURE,
        "listing": listing(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: WEB#about
    #[test]
    fn the_result_says_what_the_web_interface_is_and_its_licence() {
        let result = &response()["result"];
        assert_eq!(result["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(result["source"], SOURCE);
        assert_eq!(result["publisher"], PUBLISHER);
        assert_eq!(result["notice"], NOTICE);
        assert_eq!(result["licence"], LICENCE);
        assert_eq!(result["listing"], json!(listing()));
        let infrastructure = result["infrastructure"].as_array().unwrap();
        assert_eq!(infrastructure.len(), INFRASTRUCTURE.len());
        for (given, software) in infrastructure.iter().zip(&INFRASTRUCTURE) {
            assert_eq!(
                *given,
                json!({
                    "name": software.name,
                    "version": software.version,
                    "licence": software.licence,
                    "address": software.address,
                })
            );
        }
    }

    // spec: WEB#about
    #[test]
    fn what_is_served_is_that_response() {
        assert_eq!(serde_json::from_str::<Value>(about()).unwrap(), response());
    }
}
