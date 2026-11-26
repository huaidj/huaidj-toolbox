//! Shared review boundary: purpose metadata cannot authorize a preview placeholder.
use serde::{Deserialize, Serialize};

pub const UNREVIEWED: &str = "preview_only_not_authorized";

/// Validate both plain user statements and the legacy `statement; role=...` form.
/// A reserved machine token anywhere in the serialized value remains unreviewed.
pub fn normalize_statement(value: &str) -> Result<String, String> {
    if value.len() > 4096 || value.contains('\0') {
        return Err("artwork_identity_review_required".into());
    }
    if value
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|part| part.eq_ignore_ascii_case(UNREVIEWED))
    {
        return Err("artwork_identity_review_required".into());
    }
    let mut statements = Vec::new();
    for part in value.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((key, role)) = part.split_once('=') {
            if key.trim().eq_ignore_ascii_case("role") {
                if !["source_image", "front_reviewed"]
                    .iter()
                    .any(|allowed| role.trim().eq_ignore_ascii_case(allowed))
                {
                    return Err("cover_role_requires_review".into());
                }
                continue;
            }
        }
        statements.push(part);
    }
    if statements.is_empty() {
        return Err("artwork_identity_review_required".into());
    }
    Ok(statements.join("; "))
}

pub fn identity_valid(value: &str) -> bool {
    normalize_statement(value).is_ok()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    SourceImage,
    FrontReviewed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtworkReview {
    statement: String,
    role: Role,
}

impl ArtworkReview {
    pub fn new(statement: &str, role: &str) -> Result<Self, String> {
        // The user-supplied statement is checked before role serialization.
        let statement = normalize_statement(statement)?;
        let role = match role {
            "source_image" => Role::SourceImage,
            "front_reviewed" => Role::FrontReviewed,
            _ => return Err("cover_role_requires_review".into()),
        };
        Ok(Self { statement, role })
    }

    pub fn from_saved(value: &serde_json::Value) -> Result<Self, String> {
        let review: Self = serde_json::from_value(value.clone())
            .map_err(|_| "saved_queue_review_required".to_string())?;
        if normalize_statement(&review.statement)? != review.statement {
            return Err("saved_queue_review_required".into());
        }
        Ok(review)
    }

    pub fn identity(&self) -> String {
        format!("{}; role={}", self.statement, self.role())
    }

    pub fn statement(&self) -> &str {
        &self.statement
    }

    pub fn role(&self) -> &str {
        match self.role {
            Role::SourceImage => "source_image",
            Role::FrontReviewed => "front_reviewed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn placeholders_empty_and_purpose_only_are_never_reviewed() {
        for value in [
            "",
            " \t\n",
            UNREVIEWED,
            " PREVIEW_ONLY_NOT_AUTHORIZED ",
            "preview_only_not_authorized; role=source_image",
            "PREVIEW_ONLY_NOT_AUTHORIZED ; ROLE = front_reviewed",
            "preview_only_not_authorized; role=source_image; role=source_image",
            "review=preview_only_not_authorized; role=source_image",
            "; role=source_image",
            "ROLE = FRONT_REVIEWED",
            "role=unknown",
            "checked\0",
        ] {
            assert!(!identity_valid(value), "accepted {value:?}");
            assert!(ArtworkReview::new(value, "source_image").is_err());
        }
    }
    #[test]
    fn legitimate_review_round_trips_without_growing_purpose_metadata() {
        let r = ArtworkReview::new(
            " 精确同音频来源图，隔离关联; role=source_image ",
            "source_image",
        )
        .unwrap();
        assert_eq!(
            r.identity(),
            "精确同音频来源图，隔离关联; role=source_image"
        );
        assert!(identity_valid(&r.identity()));
        assert_eq!(
            ArtworkReview::from_saved(&serde_json::to_value(&r).unwrap()).unwrap(),
            r
        );
        assert!(ArtworkReview::new("source image verified locally", "front_reviewed").is_ok());
    }
    #[test]
    fn saved_serialized_state_is_revalidated() {
        for statement in [
            UNREVIEWED,
            "preview_only_not_authorized; role=source_image",
            "",
            "role=source_image",
            " legitimate; role=source_image ",
        ] {
            assert!(ArtworkReview::from_saved(
                &serde_json::json!({"statement":statement,"role":"source_image"})
            )
            .is_err());
        }
        assert!(ArtworkReview::from_saved(
            &serde_json::json!({"statement":"checked","role":"unknown"})
        )
        .is_err());
    }
}
