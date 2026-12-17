use crate::config_cmd::read_providers_document;

pub fn run_provider_list() -> (i32, String, String) {
    match read_providers_document() {
        Ok(doc) => {
            let endpoints = doc
                .get("endpoints")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if endpoints.is_empty() {
                return (
                    0,
                    "No endpoints configured. Run \"champ setup\" for local Ollama defaults.\n"
                        .into(),
                    String::new(),
                );
            }
            let mut out = String::new();
            for ep in endpoints {
                let id = ep.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                let name = ep.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                let provider = ep.get("provider").and_then(|v| v.as_str()).unwrap_or("?");
                let base = ep
                    .get("baseUrl")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let default = ep
                    .get("isDefault")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let flags = if default { "default" } else { "" };
                out.push_str(&format!("{id}\t{name}\t{provider}\t{base}\t{flags}\n"));
            }
            (0, out, String::new())
        }
        Err(e) => (1, String::new(), format!("champ: {e}\n")),
    }
}