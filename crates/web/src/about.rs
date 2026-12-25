//! What the web interface is, and the licences it is distributed under, for
//! the console to show.

use seedling_licences::{LICENCE, NOTICE, PUBLISHER, SOURCE, listing};
use serde_json::{Value, json};

use crate::own_method::reply;

/// The response to an `/about` request, as one JSON object.
// spec: WEB#about
pub fn about() -> Value {
    reply(Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "source": SOURCE,
        "publisher": PUBLISHER,
        "notice": NOTICE,
        "licence": LICENCE,
        "listing": listing(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: WEB#about
    #[test]
    fn the_result_says_what_the_web_interface_is_and_its_licence() {
        let result = &about()["result"];
        assert_eq!(result["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(result["source"], SOURCE);
        assert_eq!(result["publisher"], PUBLISHER);
        assert_eq!(result["notice"], NOTICE);
        assert_eq!(result["licence"], LICENCE);
        assert_eq!(result["listing"], json!(listing()));
    }
}
