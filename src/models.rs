//! The `kb_*` tables. Write content through the package functions (they keep each row and its
//! default-language version in sync); reading through the models is fine.

use laravel::db::Json;
use laravel::model::model;
use laravel::time::Timestamp;
use serde_json::Value;

use crate::{ArticleStatus, AssetKind, Audience, TranslationStatus};

/// A node of the category tree. `name`, `slug` and `description` mirror its default-language
/// version: change them and call [`save_category`](crate::save_category).
#[model(table = "kb_categories")]
pub struct Category {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub icon: Option<String>,
    #[default]
    pub visibility: Audience,
    #[default]
    pub is_active: bool,
    #[default]
    pub sort_order: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub deleted_at: Option<Timestamp>,
}

/// One language version of a category.
#[model(table = "kb_category_translations")]
pub struct CategoryTranslation {
    pub id: i64,
    pub category_id: i64,
    pub locale: String,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// An article. Its content columns mirror its default-language version and its status decides
/// that version's status: change them and call [`save_article`](crate::save_article).
#[model(table = "kb_articles")]
pub struct Article {
    pub id: i64,
    pub uuid: String,
    pub category_id: i64,
    pub title: String,
    pub slug: String,
    pub content: String,
    pub excerpt: Option<String>,
    pub author_type: String,
    pub author_id: i64,
    #[default]
    pub status: ArticleStatus,
    #[default]
    pub visibility: Audience,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
    pub seo_keywords: Option<String>,
    #[default]
    pub view_count: i64,
    #[default]
    pub helpful_count: i64,
    #[default]
    pub not_helpful_count: i64,
    pub published_at: Option<Timestamp>,
    #[default]
    pub current_version: i32,
    #[default]
    pub sort_order: i32,
    pub metadata: Option<Json<Value>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub deleted_at: Option<Timestamp>,
}

/// One language version of an article.
#[model(table = "kb_article_translations")]
pub struct ArticleTranslation {
    pub id: i64,
    pub article_id: i64,
    pub locale: String,
    pub title: String,
    pub slug: String,
    pub content: String,
    pub excerpt: Option<String>,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
    pub seo_keywords: Option<String>,
    #[default]
    pub status: TranslationStatus,
    pub published_at: Option<Timestamp>,
    #[default]
    pub is_outdated: bool,
    pub outdated_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// One history entry of an article, in one language.
#[model(table = "kb_article_versions")]
pub struct ArticleVersion {
    pub id: i64,
    pub article_id: i64,
    pub version_number: i32,
    pub locale: Option<String>,
    pub title: String,
    pub content: String,
    pub excerpt: Option<String>,
    pub editor_type: String,
    pub editor_id: i64,
    pub change_notes: Option<String>,
    pub created_at: Timestamp,
}

/// One "was this helpful?" answer.
#[model(table = "kb_article_feedback")]
pub struct ArticleFeedback {
    pub id: i64,
    pub article_id: i64,
    pub user_type: Option<String>,
    pub user_id: Option<i64>,
    pub is_helpful: bool,
    pub comment: Option<String>,
    pub ip_address: Option<String>,
    pub created_at: Timestamp,
}

/// An ordered link from an article to a related one.
#[model(table = "kb_article_relations")]
pub struct ArticleRelation {
    pub id: i64,
    pub article_id: i64,
    pub related_article_id: i64,
    #[default]
    pub sort_order: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A curated, ordered list of articles. Like a category, `name`, `slug` and `description` mirror
/// its default-language version: change them and call [`save_collection`](crate::save_collection).
#[model(table = "kb_collections")]
pub struct Collection {
    pub id: i64,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    #[default]
    pub is_active: bool,
    #[default]
    pub sort_order: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub deleted_at: Option<Timestamp>,
}

/// One language version of a collection.
#[model(table = "kb_collection_translations")]
pub struct CollectionTranslation {
    pub id: i64,
    pub collection_id: i64,
    pub locale: String,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// An article's place in a collection.
#[model(table = "kb_collection_article")]
pub struct CollectionArticle {
    pub id: i64,
    pub collection_id: i64,
    pub article_id: i64,
    #[default]
    pub sort_order: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// An image or file an article owns. `locale` is `None` for a shared asset (the default language's
/// assets are shared) or a non-default language.
#[model(table = "kb_article_assets")]
pub struct ArticleAsset {
    pub id: i64,
    pub uuid: String,
    pub article_id: i64,
    pub kind: AssetKind,
    pub locale: Option<String>,
    pub disk: String,
    pub path: String,
    pub original_name: String,
    pub mime_type: String,
    pub size: i64,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
