use serde::{Deserialize, Serialize};

macro_rules! record {
    ($name:ident { $($field:ident : $ty:ty),* $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $(pub $field: $ty),* }
    };
}
record!(Request {
    schema: String, as_of_epoch: u64, territory: String, budget: Budget,
    requirements: Vec<Requirement>, quotes: Vec<Quote>, fx: Vec<Fx>,
    selected_product_keys: Option<Vec<String>>
});
record!(Budget { limit_cny_cents: Option<u64>, scope: String });
record!(Requirement {
    id: String, title: Option<String>, artist: Option<String>, version: Option<String>,
    remixer: Option<String>, isrc: Option<String>, duration_seconds: Option<u64>,
    target_format: String, alias_of: Option<String>, decision: String,
    decision_source: Option<String>, decision_evidence_ref: Option<String>
});
record!(Recording {
    requirement_id: String, title: Option<String>, artist: Option<String>, version: Option<String>,
    remixer: Option<String>, isrc: Option<String>, duration_seconds: Option<u64>,
    match_confirmation: String, match_note: String
});
record!(Quote {
    id: String, provider: String, product_identity: String, product_url: String,
    item_type: String, recordings: Vec<Recording>, format: String, territory: String,
    downloadable: Option<bool>, purchasable: Option<bool>, eligibility_verified: Option<bool>,
    purchase_prerequisite: String, state: String, updated_epoch: Option<u64>,
    price: Price, source: Source
});
record!(Price {
    amount: Option<String>, currency: String, kind: String,
    tax: Fee, format_fee: Fee, mandatory_fee: Fee, shipping: String
});
record!(Fee { status: String, amount: Option<String> });
record!(Source {
    method: String, source_uri: String, note: String,
    observed_epoch: Option<u64>, collected_epoch: Option<u64>,
    evidence_sha256: Option<String>, snapshot_ref: Option<String>
});
record!(Fx {
    currency: String, rate_to_cny: String, source: String, source_uri: String,
    rate_as_of_epoch: Option<u64>, collected_epoch: Option<u64>, evidence_sha256: Option<String>
});
