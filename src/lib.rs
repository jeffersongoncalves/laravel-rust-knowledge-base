//! A multilingual knowledge base for Laravel for Rust.
//!
//! A category tree, articles with version history, feedback and related articles, curated
//! collections, one version per configured language with the default language authoritative, a
//! single visibility rule (public, customers, internal) that also covers the category tree, a
//! help-center read API that resolves every page for a language and audience, and article images
//! and files served through a route that checks the article's visibility on every request.

mod assets;
mod content;
mod help;
mod models;
mod visibility;

use std::fmt;
use std::str::FromStr;

use laravel::config::{Config, Env};
use laravel::console::clap;
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use serde::{Deserialize, Serialize};

pub use assets::{
    MoveReport, PruneReport, article_assets, asset_served_publicly, asset_url, asset_usage,
    broken_references, delete_asset, delete_assets_for_locale, move_assets, prune_assets,
    purge_assets, resolve_assets, serve_asset, store_asset,
};
pub use content::{
    ArticleText, Label, NewArticle, NewCategory, NewCollection, Resolved, ResolvedArticle,
    ResolvedCategory, ResolvedCollection, SearchOptions, SearchResult, add_feedback,
    add_to_collection, archive_article, article_translation, article_versions,
    category_translation, collection_article_ids, collection_translation, create_article,
    create_category, create_collection, delete_article, delete_article_translation,
    delete_category, delete_category_translation, delete_collection_translation, drift,
    flag_other_translations_outdated, force_delete_article, increment_view_count, mark_up_to_date,
    outdated_translations, publish_article, put_article_translation, put_category_translation,
    put_collection_translation, remove_from_collection, reorder_collection, resolve_article,
    resolve_article_by_slug, resolve_category, resolve_category_by_slug, resolve_collection,
    resolve_collection_by_slug, save_article, save_category, save_collection, search,
    update_article, update_article_translation,
};
pub use help::{
    ArticlePage, CategoryNode, CategoryPage, CollectionPage, help_article, help_categories,
    help_category, help_collection, help_search,
};
pub use models::{
    Article, ArticleAsset, ArticleFeedback, ArticleRelation, ArticleTranslation, ArticleVersion,
    Category, CategoryTranslation, Collection, CollectionArticle, CollectionTranslation,
};
pub use visibility::{
    article_visible_to, articles, category_ids_for, category_visible_to, levels,
    staff_only_articles, visible_articles,
};

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $value:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, laravel::Enum)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$vmeta])* $variant),+ }

        impl $name {
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $value),+ }
            }
        }

        impl FromStr for $name {
            type Err = laravel::Error;

            fn from_str(value: &str) -> laravel::Result<Self> {
                match value {
                    $($value => Ok(Self::$variant),)+
                    other => Err(invalid(format!("Unknown {} `{other}`.", stringify!($name)))),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

string_enum!(
    /// An article's publishing state.
    ArticleStatus {
        #[default]
        Draft => "draft",
        Published => "published",
        Archived => "archived",
    }
);

string_enum!(
    /// Both an article's (or category's) visibility and who reads: the public, signed-in
    /// customers or staff. Who counts as a customer is the app's decision.
    Audience {
        #[default]
        Public => "public",
        Customers => "customers",
        Internal => "internal",
    }
);

string_enum!(
    /// The state of one language version of an article.
    TranslationStatus {
        #[default]
        Draft => "draft",
        Published => "published",
    }
);

string_enum!(
    /// Images and files.
    AssetKind {
        #[default]
        Image => "image",
        File => "file",
    }
);

string_enum!(
    /// What a reader gets when a language has no readable version.
    MissingTranslation {
        /// The authoritative (default-language) version.
        #[default]
        Fallback => "fallback",
        /// Nothing.
        Hide => "hide",
    }
);

/// Points at a row of another model (author, editor, user): its morph type and key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ref {
    pub kind: String,
    pub id: i64,
}

impl Ref {
    #[must_use]
    pub fn new(kind: impl Into<String>, id: i64) -> Self {
        Self {
            kind: kind.into(),
            id,
        }
    }
}

/// Package config, read from `KB_*` env vars. Change it after the env in the app's config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnowledgeBaseConfig {
    /// `KB_LOCALES`, comma separated, default `en`.
    pub locales: Vec<String>,
    /// `KB_DEFAULT_LOCALE`, default `en`: the authoritative language; must be in `locales`.
    pub default_locale: String,
    /// `KB_MISSING_TRANSLATION`: `fallback` (default) or `hide`.
    pub missing_translation: MissingTranslation,
    /// `KB_DEFAULT_VISIBILITY` of new articles, default `public`.
    pub default_visibility: Audience,
    /// `KB_VERSIONING`, `KB_FEEDBACK`, `KB_TRACK_VIEWS`: default true.
    pub versioning: bool,
    pub feedback: bool,
    pub track_views: bool,
    /// `KB_SEARCH_RESULTS_LIMIT`, default 20.
    pub search_results_limit: u64,
    /// `KB_ATTACHMENTS_DISK` new assets are stored on, default `local`.
    pub disk: String,
    /// `KB_ATTACHMENTS_DIRECTORY`, default `knowledge-base`: every article gets `articles/{uuid}`.
    pub directory: String,
    /// `KB_ATTACHMENTS_ROUTE`, default true: serve assets through `GET /{prefix}/{asset}/{name?}`.
    /// Off: links use the disk's own URLs (the disk must then be public).
    pub route: bool,
    /// `KB_ATTACHMENTS_ROUTE_PREFIX`, default `knowledge-base/assets`.
    pub route_prefix: String,
    /// `KB_ATTACHMENTS_SIGNED_URL_MINUTES`, default 30, rounded up to the end of the hour.
    pub signed_url_minutes: u64,
    /// `KB_ATTACHMENTS_CACHE_MAX_AGE` in seconds for public assets, default 3600.
    pub cache_max_age: u64,
    /// Accepted MIME types, detected from the contents. Default JPEG, PNG, WebP / PDF.
    pub image_types: Vec<String>,
    pub file_types: Vec<String>,
    /// `KB_ATTACHMENTS_IMAGES_MAX_SIZE` (default 5120) / `KB_ATTACHMENTS_FILES_MAX_SIZE` (default
    /// 10240), in kilobytes; 0 = no limit.
    pub image_max_size_kb: u64,
    pub file_max_size_kb: u64,
}

impl Default for KnowledgeBaseConfig {
    fn default() -> Self {
        Self {
            locales: vec!["en".into()],
            default_locale: "en".into(),
            missing_translation: MissingTranslation::Fallback,
            default_visibility: Audience::Public,
            versioning: true,
            feedback: true,
            track_views: true,
            search_results_limit: 20,
            disk: "local".into(),
            directory: "knowledge-base".into(),
            route: true,
            route_prefix: "knowledge-base/assets".into(),
            signed_url_minutes: 30,
            cache_max_age: 3600,
            image_types: ["image/jpeg", "image/png", "image/webp"]
                .map(str::to_owned)
                .to_vec(),
            file_types: vec!["application/pdf".into()],
            image_max_size_kb: 5120,
            file_max_size_kb: 10_240,
        }
    }
}

impl KnowledgeBaseConfig {
    /// Rejects a default locale outside `locales`.
    ///
    /// # Errors
    ///
    /// When the default locale isn't configured.
    pub fn validate(&self) -> laravel::Result<()> {
        if self.locales.contains(&self.default_locale) {
            return Ok(());
        }
        Err(laravel::Error::msg(format!(
            "knowledge-base: default locale [{}] is not part of the configured locales [{}]",
            self.default_locale,
            self.locales.join(", ")
        )))
    }

    #[must_use]
    pub fn is_configured(&self, locale: &str) -> bool {
        self.locales.iter().any(|l| l == locale)
    }
}

/// The resolved config.
///
/// # Panics
///
/// Outside an application context, or without [`KnowledgeBaseServiceProvider`].
#[must_use]
pub fn settings() -> KnowledgeBaseConfig {
    laravel::config::config()
        .section::<KnowledgeBaseConfig>()
        .clone()
}

pub(crate) fn invalid(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(422, message.into())
}

/// `kb:verify-translations`: lists every [`drift`] line and fails when there is one.
#[derive(clap::Parser)]
#[command(
    name = "kb:verify-translations",
    about = "Check that every article and category matches its default-language version"
)]
pub struct VerifyTranslationsCommand;

#[laravel::console::command]
impl VerifyTranslationsCommand {
    async fn handle(self) -> laravel::Result<()> {
        let lines = drift().await?;
        if lines.is_empty() {
            println!("All translations are in sync.");
            return Ok(());
        }
        for line in &lines {
            eprintln!("{line}");
        }
        Err(laravel::Error::msg(format!(
            "{} drift(s) found.",
            lines.len()
        )))
    }
}

/// `kb:prune-assets [--dry-run]`: deletes stray files and folders of deleted articles, reports
/// assets whose file is missing.
#[derive(clap::Parser)]
#[command(
    name = "kb:prune-assets",
    about = "Delete asset files no article uses any more"
)]
pub struct PruneAssetsCommand {
    /// List what would be deleted without deleting.
    #[arg(long)]
    dry_run: bool,
}

#[laravel::console::command]
impl PruneAssetsCommand {
    async fn handle(self) -> laravel::Result<()> {
        let report = prune_assets(self.dry_run).await?;
        for file in &report.stray_files {
            println!("Stray file: {file}");
        }
        for folder in &report.deleted_article_folders {
            println!("Folder of a deleted article: {folder}");
        }
        for missing in &report.missing_files {
            eprintln!("Missing file for asset {missing}");
        }
        let removed = report.stray_files.len() + report.deleted_article_folders.len();
        if removed == 0 {
            println!("Nothing to prune.");
        } else if self.dry_run {
            println!("{removed} item(s) would be removed.");
        } else {
            println!("Removed {removed} item(s).");
        }
        Ok(())
    }
}

/// `kb:move-assets [--dry-run]`: moves every asset to the configured disk.
#[derive(clap::Parser)]
#[command(
    name = "kb:move-assets",
    about = "Move article assets to the configured attachments disk"
)]
pub struct MoveAssetsCommand {
    /// List what would move without moving.
    #[arg(long)]
    dry_run: bool,
}

#[laravel::console::command]
impl MoveAssetsCommand {
    async fn handle(self) -> laravel::Result<()> {
        let report = move_assets(self.dry_run).await?;
        for line in &report.moved {
            println!("{line}");
        }
        for line in &report.failed {
            eprintln!("Failed: {line}");
        }
        let verb = if self.dry_run { "Would move" } else { "Moved" };
        println!("{verb} {} asset(s).", report.moved.len());
        if report.failed.is_empty() {
            Ok(())
        } else {
            Err(laravel::Error::msg(format!(
                "{} asset(s) could not be moved.",
                report.failed.len()
            )))
        }
    }
}

/// Reads `KB_*`, registers the migration, the three commands and (unless
/// `KB_ATTACHMENTS_ROUTE=false`) the asset route. An invalid language setup stops the boot.
pub struct KnowledgeBaseServiceProvider;

fn list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

impl ServiceProvider for KnowledgeBaseServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        let d = KnowledgeBaseConfig::default();
        config.set(KnowledgeBaseConfig {
            locales: env
                .get::<String>("KB_LOCALES")
                .map(|v| list(&v))
                .filter(|l| !l.is_empty())
                .unwrap_or(d.locales),
            default_locale: env.get("KB_DEFAULT_LOCALE").unwrap_or(d.default_locale),
            missing_translation: env
                .get("KB_MISSING_TRANSLATION")
                .unwrap_or(d.missing_translation),
            default_visibility: env
                .get("KB_DEFAULT_VISIBILITY")
                .unwrap_or(d.default_visibility),
            versioning: env.get("KB_VERSIONING").unwrap_or(d.versioning),
            feedback: env.get("KB_FEEDBACK").unwrap_or(d.feedback),
            track_views: env.get("KB_TRACK_VIEWS").unwrap_or(d.track_views),
            search_results_limit: env
                .get("KB_SEARCH_RESULTS_LIMIT")
                .unwrap_or(d.search_results_limit),
            disk: env.get("KB_ATTACHMENTS_DISK").unwrap_or(d.disk),
            directory: env.get("KB_ATTACHMENTS_DIRECTORY").unwrap_or(d.directory),
            route: env.get("KB_ATTACHMENTS_ROUTE").unwrap_or(d.route),
            route_prefix: env
                .get("KB_ATTACHMENTS_ROUTE_PREFIX")
                .unwrap_or(d.route_prefix),
            signed_url_minutes: env
                .get("KB_ATTACHMENTS_SIGNED_URL_MINUTES")
                .unwrap_or(d.signed_url_minutes),
            cache_max_age: env
                .get("KB_ATTACHMENTS_CACHE_MAX_AGE")
                .unwrap_or(d.cache_max_age),
            image_max_size_kb: env
                .get("KB_ATTACHMENTS_IMAGES_MAX_SIZE")
                .unwrap_or(d.image_max_size_kb),
            file_max_size_kb: env
                .get("KB_ATTACHMENTS_FILES_MAX_SIZE")
                .unwrap_or(d.file_max_size_kb),
            ..d
        });
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.commands().add::<VerifyTranslationsCommand>();
        app.commands().add::<PruneAssetsCommand>();
        app.commands().add::<MoveAssetsCommand>();
        let config = app.config().section::<KnowledgeBaseConfig>().clone();
        let prefix = config.route_prefix.trim_matches('/').to_owned();
        if config.route && !prefix.is_empty() {
            app.routing().routes(move |route| {
                route.get(&format!("/{prefix}/{{asset}}/{{name?}}"), serve_asset);
            });
        }
    }

    async fn boot(&self, _app: &Container) -> laravel::Result<()> {
        laravel::config::config()
            .section::<KnowledgeBaseConfig>()
            .validate()
    }
}

laravel::db::migrations!(fn migrations = "database/migrations");
