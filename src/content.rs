//! Writing content and languages, resolving what a reader gets, search and history.
//!
//! The default language is authoritative: an article, category or collection row mirrors its
//! version in that language. Saving the row (`save_*`) writes that version; writing that version
//! (`put_*_translation`) writes the row.

use std::collections::BTreeMap;

use laravel::db::{Builder, Json, any};
use laravel::model::{create, update};
use laravel::str::Str;
use laravel::time::Timestamp;
use serde_json::Value;

use crate::assets::{delete_assets_for_locale, purge_assets};
use crate::visibility::{
    article_visible_to, category_visible_to, staff_only_articles, visible_articles,
};
use crate::{
    Article, ArticleFeedback, ArticleStatus, ArticleTranslation, ArticleVersion, Audience,
    Category, CategoryTranslation, Collection, CollectionArticle, CollectionTranslation,
    KnowledgeBaseConfig, MissingTranslation, Ref, TranslationStatus, invalid, settings,
};

fn slug_error(slug: &str) -> laravel::Error {
    invalid(format!(
        "The slug [{slug}] already belongs to another record."
    ))
}

fn guard_locale(config: &KnowledgeBaseConfig, locale: &str) -> laravel::Result<()> {
    if config.is_configured(locale) {
        Ok(())
    } else {
        Err(invalid(format!("Locale [{locale}] is not configured.")))
    }
}

/// Slugs `value` (a uuid when that is empty) and appends `-1`, `-2`... until `taken` says no.
async fn unique_slug(
    value: &str,
    taken: impl AsyncFn(&str) -> laravel::Result<bool>,
) -> laravel::Result<String> {
    let mut base = value.slug();
    if base.is_empty() {
        base = laravel::str::uuid().to_string();
    }
    let mut slug = base.clone();
    let mut counter = 1;
    while taken(&slug).await? {
        slug = format!("{base}-{counter}");
        counter += 1;
    }
    Ok(slug)
}

/// The fields an article mirrors from its default-language version.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArticleText {
    pub title: String,
    pub slug: String,
    pub content: String,
    pub excerpt: Option<String>,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
    pub seo_keywords: Option<String>,
}

impl ArticleText {
    #[must_use]
    pub fn new(
        title: impl Into<String>,
        slug: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            slug: slug.into(),
            content: content.into(),
            ..Self::default()
        }
    }

    fn of_article(a: &Article) -> Self {
        Self {
            title: a.title.clone(),
            slug: a.slug.clone(),
            content: a.content.clone(),
            excerpt: a.excerpt.clone(),
            seo_title: a.seo_title.clone(),
            seo_description: a.seo_description.clone(),
            seo_keywords: a.seo_keywords.clone(),
        }
    }

    fn of_translation(t: &ArticleTranslation) -> Self {
        Self {
            title: t.title.clone(),
            slug: t.slug.clone(),
            content: t.content.clone(),
            excerpt: t.excerpt.clone(),
            seo_title: t.seo_title.clone(),
            seo_description: t.seo_description.clone(),
            seo_keywords: t.seo_keywords.clone(),
        }
    }
}

/// The fields a category or collection mirrors from its default-language version.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Label {
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
}

impl Label {
    #[must_use]
    pub fn new(name: impl Into<String>, slug: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            slug: slug.into(),
            description: None,
        }
    }
}

// ---- Articles ------------------------------------------------------------------------------

/// A new article. An empty `slug` is generated from the title; `visibility: None` takes
/// `KB_DEFAULT_VISIBILITY`.
#[derive(Debug, Clone, Default)]
pub struct NewArticle {
    pub category_id: i64,
    pub title: String,
    pub slug: String,
    pub content: String,
    pub excerpt: Option<String>,
    pub visibility: Option<Audience>,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
    pub seo_keywords: Option<String>,
    pub sort_order: i32,
    pub metadata: Option<Value>,
}

impl NewArticle {
    #[must_use]
    pub fn new(category_id: i64, title: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            category_id,
            title: title.into(),
            content: content.into(),
            ..Self::default()
        }
    }
}

async fn article_slug_taken(article_id: i64, slug: &str) -> laravel::Result<bool> {
    if slug.is_empty() {
        return Ok(false);
    }
    ArticleTranslation::query()
        .filter(ArticleTranslation::slug.eq(slug) & ArticleTranslation::article_id.ne(article_id))
        .exists()
        .await
}

/// Stores a draft article written by `author`: version 1 in the history (when versioning is on)
/// and its default-language version.
///
/// # Errors
///
/// `422` when the slug belongs to another article in any language; a failed write.
pub async fn create_article(new: NewArticle, author: &Ref) -> laravel::Result<Article> {
    let config = settings();
    laravel::db::transaction(async |_| {
        let slug = if new.slug.is_empty() {
            unique_slug(&new.title, async |s| {
                Ok(Article::query()
                    .filter(Article::slug.eq(s))
                    .exists()
                    .await?
                    || article_slug_taken(0, s).await?)
            })
            .await?
        } else {
            new.slug.clone()
        };
        if article_slug_taken(0, &slug).await? {
            return Err(slug_error(&slug));
        }
        let article = create!(Article {
            uuid: laravel::str::uuid().to_string(),
            category_id: new.category_id,
            title: new.title.clone(),
            slug,
            content: new.content.clone(),
            excerpt: new.excerpt.clone(),
            author_type: author.kind.clone(),
            author_id: author.id,
            visibility: new.visibility.unwrap_or(config.default_visibility),
            seo_title: new.seo_title.clone(),
            seo_description: new.seo_description.clone(),
            seo_keywords: new.seo_keywords.clone(),
            published_at: None,
            current_version: 1,
            sort_order: new.sort_order,
            metadata: new.metadata.clone().map(Json),
            deleted_at: None,
        })
        .await?;
        sync_article_translation(&article, &config).await?;
        if config.versioning {
            create!(ArticleVersion {
                article_id: article.id,
                version_number: 1,
                locale: Some(config.default_locale.clone()),
                title: article.title.clone(),
                content: article.content.clone(),
                excerpt: article.excerpt.clone(),
                editor_type: author.kind.clone(),
                editor_id: author.id,
                change_notes: Some("Initial version".to_owned()),
                created_at: Timestamp::now(),
            })
            .await?;
        }
        Ok(article)
    })
    .await
}

/// Writes the article's default-language version from the row.
async fn sync_article_translation(
    a: &Article,
    config: &KnowledgeBaseConfig,
) -> laravel::Result<()> {
    let status = if a.status == ArticleStatus::Published {
        TranslationStatus::Published
    } else {
        TranslationStatus::Draft
    };
    let text = ArticleText::of_article(a);
    match article_translation(a.id, &config.default_locale).await? {
        Some(mut t) => {
            update!(t {
                title: text.title,
                slug: text.slug,
                content: text.content,
                excerpt: text.excerpt,
                seo_title: text.seo_title,
                seo_description: text.seo_description,
                seo_keywords: text.seo_keywords,
                status,
            })
            .await
        }
        None => create!(ArticleTranslation {
            article_id: a.id,
            locale: config.default_locale.clone(),
            title: text.title,
            slug: text.slug,
            content: text.content,
            excerpt: text.excerpt,
            seo_title: text.seo_title,
            seo_description: text.seo_description,
            seo_keywords: text.seo_keywords,
            status,
            published_at: a.published_at,
            outdated_at: None,
        })
        .await
        .map(|_| ()),
    }
}

/// Writes every column of an article the caller changed and its default-language version (the
/// mirrored columns and the status), then reloads it.
///
/// # Errors
///
/// `422` when the slug belongs to another article in any language; a failed write.
pub async fn save_article(a: &mut Article) -> laravel::Result<()> {
    if article_slug_taken(a.id, &a.slug).await? {
        return Err(slug_error(&a.slug));
    }
    let config = settings();
    let row = a.clone();
    laravel::db::transaction(async |_| {
        Article::query()
            .filter(Article::id.eq(row.id))
            .update()
            .category_id(row.category_id)
            .title(row.title.clone())
            .slug(row.slug.clone())
            .content(row.content.clone())
            .excerpt(row.excerpt.clone())
            .status(row.status)
            .visibility(row.visibility)
            .seo_title(row.seo_title.clone())
            .seo_description(row.seo_description.clone())
            .seo_keywords(row.seo_keywords.clone())
            .published_at(row.published_at)
            .sort_order(row.sort_order)
            .metadata(row.metadata.clone())
            .await?;
        sync_article_translation(&row, &config).await
    })
    .await?;
    a.refresh().await
}

async fn add_version(
    a: &mut Article,
    locale: &str,
    text: &ArticleText,
    editor: &Ref,
    notes: Option<&str>,
) -> laravel::Result<()> {
    let next = a.current_version + 1;
    create!(ArticleVersion {
        article_id: a.id,
        version_number: next,
        locale: Some(locale.to_owned()),
        title: text.title.clone(),
        content: text.content.clone(),
        excerpt: text.excerpt.clone(),
        editor_type: editor.kind.clone(),
        editor_id: editor.id,
        change_notes: notes.map(str::to_owned),
        created_at: Timestamp::now(),
    })
    .await?;
    update!(a {
        current_version: next,
    })
    .await
}

/// Saves an article the caller changed ([`save_article`]), records the next version in the
/// history (when versioning is on) and, with `flag_others_outdated`, flags every non-default
/// version outdated.
///
/// # Errors
///
/// As [`save_article`].
pub async fn update_article(
    a: &mut Article,
    editor: &Ref,
    change_notes: Option<&str>,
    flag_others_outdated: bool,
) -> laravel::Result<()> {
    let config = settings();
    laravel::db::transaction(async |_| {
        save_article(a).await?;
        if config.versioning {
            let text = ArticleText::of_article(a);
            add_version(a, &config.default_locale, &text, editor, change_notes).await?;
        }
        if flag_others_outdated {
            flag_other_translations_outdated(a.id).await?;
        }
        Ok(())
    })
    .await?;
    a.refresh().await
}

/// An article's version in a locale.
///
/// # Errors
///
/// When the query fails.
pub async fn article_translation(
    article_id: i64,
    locale: &str,
) -> laravel::Result<Option<ArticleTranslation>> {
    ArticleTranslation::query()
        .filter(
            ArticleTranslation::article_id.eq(article_id) & ArticleTranslation::locale.eq(locale),
        )
        .first()
        .await
}

/// Creates or replaces an article's version in a locale. Changing the text of an outdated
/// version clears its outdated flag. Writing the default-language version writes the article's
/// mirrored columns (not its status: the article's status decides that version's).
///
/// # Errors
///
/// `422` for an unconfigured locale or a slug another article has in any language.
pub async fn put_article_translation(
    article_id: i64,
    locale: &str,
    text: ArticleText,
    status: TranslationStatus,
) -> laravel::Result<ArticleTranslation> {
    let config = settings();
    guard_locale(&config, locale)?;
    if article_slug_taken(article_id, &text.slug).await? {
        return Err(slug_error(&text.slug));
    }
    let authoritative = locale == config.default_locale;
    laravel::db::transaction(async |_| {
        let translation = match article_translation(article_id, locale).await? {
            Some(mut t) => {
                let changed = ArticleText::of_translation(&t) != text;
                let (is_outdated, outdated_at) = if changed {
                    (false, None)
                } else {
                    (t.is_outdated, t.outdated_at)
                };
                let status = if authoritative { t.status } else { status };
                update!(t {
                    title: text.title.clone(),
                    slug: text.slug.clone(),
                    content: text.content.clone(),
                    excerpt: text.excerpt.clone(),
                    seo_title: text.seo_title.clone(),
                    seo_description: text.seo_description.clone(),
                    seo_keywords: text.seo_keywords.clone(),
                    status,
                    is_outdated,
                    outdated_at,
                })
                .await?;
                t
            }
            None => {
                create!(ArticleTranslation {
                    article_id,
                    locale: locale.to_owned(),
                    title: text.title.clone(),
                    slug: text.slug.clone(),
                    content: text.content.clone(),
                    excerpt: text.excerpt.clone(),
                    seo_title: text.seo_title.clone(),
                    seo_description: text.seo_description.clone(),
                    seo_keywords: text.seo_keywords.clone(),
                    status,
                    published_at: (status == TranslationStatus::Published).then(Timestamp::now),
                    outdated_at: None,
                })
                .await?
            }
        };
        if authoritative {
            Article::query()
                .filter(Article::id.eq(article_id))
                .update()
                .title(text.title.clone())
                .slug(text.slug.clone())
                .content(text.content.clone())
                .excerpt(text.excerpt.clone())
                .seo_title(text.seo_title.clone())
                .seo_description(text.seo_description.clone())
                .seo_keywords(text.seo_keywords.clone())
                .await?;
        }
        Ok(translation)
    })
    .await
}

/// Changes an article's existing version in a locale ([`put_article_translation`]) and records
/// the history entry for that language.
///
/// # Errors
///
/// `422` when the article has no version in the locale; as [`put_article_translation`].
pub async fn update_article_translation(
    a: &mut Article,
    locale: &str,
    text: ArticleText,
    status: TranslationStatus,
    editor: &Ref,
    change_notes: Option<&str>,
) -> laravel::Result<ArticleTranslation> {
    if article_translation(a.id, locale).await?.is_none() {
        return Err(invalid(format!(
            "The article has no version in [{locale}]."
        )));
    }
    let versioning = settings().versioning;
    let translation = laravel::db::transaction(async |_| {
        let translation = put_article_translation(a.id, locale, text.clone(), status).await?;
        // The default-language version may have written the article row.
        a.refresh().await?;
        if versioning {
            add_version(a, locale, &text, editor, change_notes).await?;
        }
        Ok(translation)
    })
    .await?;
    a.refresh().await?;
    Ok(translation)
}

/// Deletes a non-default version of an article and the assets scoped to its language.
///
/// # Errors
///
/// `422` for the default-language version; a failed delete.
pub async fn delete_article_translation(t: ArticleTranslation) -> laravel::Result<()> {
    if t.locale == settings().default_locale {
        return Err(invalid("The authoritative version cannot be deleted."));
    }
    let (article_id, locale) = (t.article_id, t.locale.clone());
    t.delete().await?;
    delete_assets_for_locale(article_id, &locale).await
}

/// Marks every non-default version of an article outdated. Returns how many.
///
/// # Errors
///
/// When the update fails.
pub async fn flag_other_translations_outdated(article_id: i64) -> laravel::Result<u64> {
    ArticleTranslation::query()
        .filter(
            ArticleTranslation::article_id.eq(article_id)
                & ArticleTranslation::locale.ne(settings().default_locale),
        )
        .update()
        .is_outdated(true)
        .outdated_at(Some(Timestamp::now()))
        .await
}

/// Clears a version's outdated flag.
///
/// # Errors
///
/// When the update fails.
pub async fn mark_up_to_date(t: &mut ArticleTranslation) -> laravel::Result<()> {
    update!(t {
        is_outdated: false,
        outdated_at: None,
    })
    .await
}

/// The versions flagged outdated in a language.
///
/// # Errors
///
/// When the query fails.
pub async fn outdated_translations(locale: &str) -> laravel::Result<Vec<ArticleTranslation>> {
    ArticleTranslation::query()
        .filter(ArticleTranslation::locale.eq(locale) & ArticleTranslation::is_outdated.eq(true))
        .order_by(ArticleTranslation::id.asc())
        .get()
        .await
}

/// An article's history, oldest first.
///
/// # Errors
///
/// When the query fails.
pub async fn article_versions(article_id: i64) -> laravel::Result<Vec<ArticleVersion>> {
    ArticleVersion::query()
        .filter(ArticleVersion::article_id.eq(article_id))
        .order_by(ArticleVersion::version_number.asc())
        .get()
        .await
}

/// Publishes an article (its default-language version follows).
///
/// # Errors
///
/// As [`save_article`].
pub async fn publish_article(a: &mut Article) -> laravel::Result<()> {
    a.status = ArticleStatus::Published;
    a.published_at = Some(Timestamp::now());
    save_article(a).await
}

/// Archives an article (its default-language version becomes a draft).
///
/// # Errors
///
/// As [`save_article`].
pub async fn archive_article(a: &mut Article) -> laravel::Result<()> {
    a.status = ArticleStatus::Archived;
    save_article(a).await
}

/// Soft-deletes an article; its assets stay.
///
/// # Errors
///
/// When the update fails.
pub async fn delete_article(a: &mut Article) -> laravel::Result<()> {
    update!(a {
        deleted_at: Some(Timestamp::now()),
    })
    .await
}

/// Removes an article, its rows and its asset files.
///
/// # Errors
///
/// When a disk or the delete fails.
pub async fn force_delete_article(a: Article) -> laravel::Result<()> {
    purge_assets(&a).await?;
    a.delete().await
}

/// Counts a view, unless `KB_TRACK_VIEWS` is off.
///
/// # Errors
///
/// When the update fails.
pub async fn increment_view_count(a: &mut Article) -> laravel::Result<()> {
    if !settings().track_views {
        return Ok(());
    }
    a.increment(Article::view_count, 1).await
}

/// Records a "was this helpful?" answer (`user` may be `None`) and bumps the counter.
///
/// # Errors
///
/// `403` when `KB_FEEDBACK` is off; a failed write.
pub async fn add_feedback(
    a: &mut Article,
    helpful: bool,
    user: Option<&Ref>,
    comment: Option<&str>,
    ip_address: Option<&str>,
) -> laravel::Result<ArticleFeedback> {
    if !settings().feedback {
        return Err(laravel::abort_with(403, "Feedback is disabled."));
    }
    laravel::db::transaction(async |_| {
        let feedback = create!(ArticleFeedback {
            article_id: a.id,
            user_type: user.map(|u| u.kind.clone()),
            user_id: user.map(|u| u.id),
            is_helpful: helpful,
            comment: comment.map(str::to_owned),
            ip_address: ip_address.map(str::to_owned),
            created_at: Timestamp::now(),
        })
        .await?;
        if helpful {
            a.increment(Article::helpful_count, 1).await?;
        } else {
            a.increment(Article::not_helpful_count, 1).await?;
        }
        Ok(feedback)
    })
    .await
}

// ---- Categories and collections ------------------------------------------------------------

/// A new category (active). An empty `slug` is generated from the name.
#[derive(Debug, Clone, Default)]
pub struct NewCategory {
    pub parent_id: Option<i64>,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub visibility: Audience,
    pub sort_order: i32,
}

impl NewCategory {
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }
}

/// A new collection (active). An empty `slug` is generated from the name.
#[derive(Debug, Clone, Default)]
pub struct NewCollection {
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub sort_order: i32,
}

impl NewCollection {
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }
}

/// Categories and collections share their language logic; only the tables differ.
macro_rules! labelled {
    (
        $model:ident, $translation:ident, $owner:ident, $new:ident,
        $create:ident, $save:ident, $find:ident, $put:ident, $delete:ident, $taken:ident,
        { $($extra:ident),* $(,)? }
    ) => {
        async fn $taken(owner: i64, slug: &str) -> laravel::Result<bool> {
            if slug.is_empty() {
                return Ok(false);
            }
            $translation::query()
                .filter($translation::slug.eq(slug) & $translation::$owner.ne(owner))
                .exists()
                .await
        }

        async fn sync_label(id: i64, label: &Label, locale: &str) -> laravel::Result<()> {
            match $find(id, locale).await? {
                Some(mut t) => {
                    update!(t {
                        name: label.name.clone(),
                        slug: label.slug.clone(),
                        description: label.description.clone(),
                    })
                    .await
                }
                None => create!($translation {
                    $owner: id,
                    locale: locale.to_owned(),
                    name: label.name.clone(),
                    slug: label.slug.clone(),
                    description: label.description.clone(),
                })
                .await
                .map(|_| ()),
            }
        }

        #[doc = concat!("Stores a ", stringify!($model), " (and its default-language version).")]
        ///
        /// # Errors
        ///
        /// `422` when the slug belongs to another record in any language; a failed write.
        #[allow(clippy::clone_on_copy)]
        pub async fn $create(new: $new) -> laravel::Result<$model> {
            let locale = settings().default_locale;
            laravel::db::transaction(async |_| {
                let slug = if new.slug.is_empty() {
                    unique_slug(&new.name, async |s| {
                        Ok($model::query().filter($model::slug.eq(s)).exists().await?
                            || $taken(0, s).await?)
                    })
                    .await?
                } else {
                    new.slug.clone()
                };
                if $taken(0, &slug).await? {
                    return Err(slug_error(&slug));
                }
                let new = &new;
                let row = create!($model {
                    name: new.name.clone(),
                    slug,
                    description: new.description.clone(),
                    sort_order: new.sort_order,
                    deleted_at: None,
                    $($extra: new.$extra.clone(),)*
                })
                .await?;
                sync_label(row.id, &Label { name: row.name.clone(), slug: row.slug.clone(), description: row.description.clone() }, &locale).await?;
                Ok(row)
            })
            .await
        }

        #[doc = concat!("Writes every column of a ", stringify!($model), " the caller changed and its default-language version, then reloads it.")]
        ///
        /// # Errors
        ///
        /// `422` when the slug belongs to another record in any language; a failed write.
        pub async fn $save(row: &mut $model) -> laravel::Result<()> {
            if $taken(row.id, &row.slug).await? {
                return Err(slug_error(&row.slug));
            }
            let locale = settings().default_locale;
            let copy = row.clone();
            laravel::db::transaction(async |_| {
                save_row(&copy).await?;
                sync_label(copy.id, &Label { name: copy.name.clone(), slug: copy.slug.clone(), description: copy.description.clone() }, &locale).await
            })
            .await?;
            row.refresh().await
        }

        #[doc = concat!("A ", stringify!($model), "'s version in a locale.")]
        ///
        /// # Errors
        ///
        /// When the query fails.
        pub async fn $find(id: i64, locale: &str) -> laravel::Result<Option<$translation>> {
            $translation::query()
                .filter($translation::$owner.eq(id) & $translation::locale.eq(locale))
                .first()
                .await
        }

        #[doc = concat!("Creates or replaces a ", stringify!($model), "'s version in a locale; the default-language one writes the row.")]
        ///
        /// # Errors
        ///
        /// `422` for an unconfigured locale or a slug another record has in any language.
        pub async fn $put(id: i64, locale: &str, label: Label) -> laravel::Result<$translation> {
            let config = settings();
            guard_locale(&config, locale)?;
            if $taken(id, &label.slug).await? {
                return Err(slug_error(&label.slug));
            }
            laravel::db::transaction(async |_| {
                sync_label(id, &label, locale).await?;
                if locale == config.default_locale {
                    $model::query()
                        .filter($model::id.eq(id))
                        .update()
                        .name(label.name.clone())
                        .slug(label.slug.clone())
                        .description(label.description.clone())
                        .await?;
                }
                $find(id, locale).await?.ok_or_else(|| laravel::abort(404))
            })
            .await
        }

        #[doc = concat!("Deletes a non-default version of a ", stringify!($model), ".")]
        ///
        /// # Errors
        ///
        /// `422` for the default-language version; a failed delete.
        pub async fn $delete(t: $translation) -> laravel::Result<()> {
            if t.locale == settings().default_locale {
                return Err(invalid("The authoritative version cannot be deleted."));
            }
            t.delete().await
        }
    };
}

mod categories {
    use super::*;

    async fn save_row(c: &Category) -> laravel::Result<u64> {
        Category::query()
            .filter(Category::id.eq(c.id))
            .update()
            .parent_id(c.parent_id)
            .name(c.name.clone())
            .slug(c.slug.clone())
            .description(c.description.clone())
            .icon(c.icon.clone())
            .visibility(c.visibility)
            .is_active(c.is_active)
            .sort_order(c.sort_order)
            .deleted_at(c.deleted_at)
            .await
    }

    labelled!(
        Category, CategoryTranslation, category_id, NewCategory,
        create_category, save_category, category_translation, put_category_translation,
        delete_category_translation, category_slug_taken,
        {
            parent_id,
            icon,
            visibility,
        }
    );
}

mod collections {
    use super::*;

    async fn save_row(c: &Collection) -> laravel::Result<u64> {
        Collection::query()
            .filter(Collection::id.eq(c.id))
            .update()
            .name(c.name.clone())
            .slug(c.slug.clone())
            .description(c.description.clone())
            .is_active(c.is_active)
            .sort_order(c.sort_order)
            .deleted_at(c.deleted_at)
            .await
    }

    labelled!(
        Collection,
        CollectionTranslation,
        collection_id,
        NewCollection,
        create_collection,
        save_collection,
        collection_translation,
        put_collection_translation,
        delete_collection_translation,
        collection_slug_taken,
        {}
    );
}

pub use categories::{
    category_translation, create_category, delete_category_translation, put_category_translation,
    save_category,
};
pub use collections::{
    collection_translation, create_collection, delete_collection_translation,
    put_collection_translation, save_collection,
};

/// Soft-deletes a category: it and its subtree stop being visible.
///
/// # Errors
///
/// When the update fails.
pub async fn delete_category(c: &mut Category) -> laravel::Result<()> {
    update!(c {
        deleted_at: Some(Timestamp::now()),
    })
    .await
}

/// Appends an article to a collection (or puts it at `sort_order`); an article is in a collection
/// at most once.
///
/// # Errors
///
/// `422` when the article is already in the collection; a failed write.
pub async fn add_to_collection(
    collection_id: i64,
    article_id: i64,
    sort_order: Option<i32>,
) -> laravel::Result<()> {
    let members =
        CollectionArticle::query().filter(CollectionArticle::collection_id.eq(collection_id));
    if members
        .clone()
        .filter(CollectionArticle::article_id.eq(article_id))
        .exists()
        .await?
    {
        return Err(invalid(format!(
            "Article [{article_id}] is already in the collection."
        )));
    }
    let sort_order = match sort_order {
        Some(order) => order,
        None => members
            .max::<i32>(CollectionArticle::sort_order)
            .await?
            .map_or(1, |last| last + 1),
    };
    create!(CollectionArticle {
        collection_id,
        article_id,
        sort_order,
    })
    .await?;
    Ok(())
}

/// Takes an article out of a collection.
///
/// # Errors
///
/// When the delete fails.
pub async fn remove_from_collection(collection_id: i64, article_id: i64) -> laravel::Result<()> {
    CollectionArticle::query()
        .filter(
            CollectionArticle::collection_id.eq(collection_id)
                & CollectionArticle::article_id.eq(article_id),
        )
        .delete()
        .await?;
    Ok(())
}

/// Gives each listed article its position in the list.
///
/// # Errors
///
/// When an update fails.
pub async fn reorder_collection(collection_id: i64, article_ids: &[i64]) -> laravel::Result<()> {
    for (position, id) in (0..).zip(article_ids) {
        CollectionArticle::query()
            .filter(
                CollectionArticle::collection_id.eq(collection_id)
                    & CollectionArticle::article_id.eq(*id),
            )
            .update()
            .sort_order(position)
            .await?;
    }
    Ok(())
}

/// A collection's article ids, in order.
///
/// # Errors
///
/// When the query fails.
pub async fn collection_article_ids(collection_id: i64) -> laravel::Result<Vec<i64>> {
    CollectionArticle::query()
        .filter(CollectionArticle::collection_id.eq(collection_id))
        .order_by(CollectionArticle::sort_order.asc())
        .order_by(CollectionArticle::id.asc())
        .pluck(CollectionArticle::article_id)
        .await
}

// ---- Resolution ----------------------------------------------------------------------------

/// What a reader gets: the record, the version served, the language it is in and that version's
/// slug (redirect to it when it isn't the requested one).
#[derive(Debug, Clone)]
pub struct Resolved<M, T> {
    pub model: M,
    pub translation: T,
    pub locale: String,
    pub slug: String,
}

pub type ResolvedArticle = Resolved<Article, ArticleTranslation>;
pub type ResolvedCategory = Resolved<Category, CategoryTranslation>;
pub type ResolvedCollection = Resolved<Collection, CollectionTranslation>;

/// The requested locale, then the default one under `fallback`.
pub(crate) fn fallback_chain(config: &KnowledgeBaseConfig, locale: &str) -> Vec<String> {
    if config.missing_translation == MissingTranslation::Hide || locale == config.default_locale {
        vec![locale.to_owned()]
    } else {
        vec![locale.to_owned(), config.default_locale.clone()]
    }
}

/// Resolves an article the audience may read for a locale: its published version in that locale,
/// else (under `fallback`) its published default-language version; `None` when nothing is served.
///
/// # Errors
///
/// When a query fails.
pub async fn resolve_article(
    a: &Article,
    locale: &str,
    audience: Audience,
) -> laravel::Result<Option<ResolvedArticle>> {
    if !article_visible_to(a, audience).await? {
        return Ok(None);
    }
    for candidate in fallback_chain(&settings(), locale) {
        if let Some(t) = article_translation(a.id, &candidate).await?
            && t.status == TranslationStatus::Published
        {
            return Ok(Some(Resolved {
                model: a.clone(),
                slug: t.slug.clone(),
                translation: t,
                locale: candidate,
            }));
        }
    }
    Ok(None)
}

/// Resolves a category the audience may read for a locale (categories have no per-language
/// status).
///
/// # Errors
///
/// When a query fails.
pub async fn resolve_category(
    c: &Category,
    locale: &str,
    audience: Audience,
) -> laravel::Result<Option<ResolvedCategory>> {
    if !category_visible_to(c, audience).await? {
        return Ok(None);
    }
    for candidate in fallback_chain(&settings(), locale) {
        if let Some(t) = category_translation(c.id, &candidate).await? {
            return Ok(Some(Resolved {
                model: c.clone(),
                slug: t.slug.clone(),
                translation: t,
                locale: candidate,
            }));
        }
    }
    Ok(None)
}

/// Resolves an active, not deleted collection for a locale.
///
/// # Errors
///
/// When a query fails.
pub async fn resolve_collection(
    c: &Collection,
    locale: &str,
) -> laravel::Result<Option<ResolvedCollection>> {
    if !c.is_active || c.deleted_at.is_some() {
        return Ok(None);
    }
    for candidate in fallback_chain(&settings(), locale) {
        if let Some(t) = collection_translation(c.id, &candidate).await? {
            return Ok(Some(Resolved {
                model: c.clone(),
                slug: t.slug.clone(),
                translation: t,
                locale: candidate,
            }));
        }
    }
    Ok(None)
}

/// Finds the article owning a slug in any language and resolves it for the locale.
///
/// # Errors
///
/// When a query fails.
pub async fn resolve_article_by_slug(
    slug: &str,
    locale: &str,
    audience: Audience,
) -> laravel::Result<Option<ResolvedArticle>> {
    let Some(t) = ArticleTranslation::first_where(ArticleTranslation::slug.eq(slug)).await? else {
        return Ok(None);
    };
    match Article::find(t.article_id).await? {
        Some(a) => resolve_article(&a, locale, audience).await,
        None => Ok(None),
    }
}

/// Finds the category owning a slug in any language and resolves it.
///
/// # Errors
///
/// When a query fails.
pub async fn resolve_category_by_slug(
    slug: &str,
    locale: &str,
    audience: Audience,
) -> laravel::Result<Option<ResolvedCategory>> {
    let Some(t) = CategoryTranslation::first_where(CategoryTranslation::slug.eq(slug)).await?
    else {
        return Ok(None);
    };
    match Category::find(t.category_id).await? {
        Some(c) => resolve_category(&c, locale, audience).await,
        None => Ok(None),
    }
}

/// Finds the collection owning a slug in any language and resolves it.
///
/// # Errors
///
/// When a query fails.
pub async fn resolve_collection_by_slug(
    slug: &str,
    locale: &str,
) -> laravel::Result<Option<ResolvedCollection>> {
    let Some(t) = CollectionTranslation::first_where(CollectionTranslation::slug.eq(slug)).await?
    else {
        return Ok(None);
    };
    match Collection::find(t.collection_id).await? {
        Some(c) => resolve_collection(&c, locale).await,
        None => Ok(None),
    }
}

// ---- Drift ---------------------------------------------------------------------------------

/// Every article and category (deleted ones included) whose row differs from its default-language
/// version, or that has none. Empty means in sync; `kb:verify-translations` prints it.
///
/// # Errors
///
/// When a query fails.
pub async fn drift() -> laravel::Result<Vec<String>> {
    let locale = settings().default_locale;
    let mut lines = Vec::new();
    for a in Article::query().order_by(Article::id.asc()).get().await? {
        let Some(t) = article_translation(a.id, &locale).await? else {
            lines.push(format!(
                "Article #{} has no authoritative version in [{locale}].",
                a.id
            ));
            continue;
        };
        let (row, version) = (ArticleText::of_article(&a), ArticleText::of_translation(&t));
        let fields = [
            ("title", row.title == version.title),
            ("slug", row.slug == version.slug),
            ("content", row.content == version.content),
            ("excerpt", row.excerpt == version.excerpt),
            ("seo_title", row.seo_title == version.seo_title),
            (
                "seo_description",
                row.seo_description == version.seo_description,
            ),
            ("seo_keywords", row.seo_keywords == version.seo_keywords),
        ];
        for (name, same) in fields {
            if !same {
                lines.push(format!("Article #{} [{locale}] differs in [{name}].", a.id));
            }
        }
    }
    for c in Category::query().order_by(Category::id.asc()).get().await? {
        let Some(t) = category_translation(c.id, &locale).await? else {
            lines.push(format!("Category #{} has no version in [{locale}].", c.id));
            continue;
        };
        let fields = [
            ("name", c.name == t.name),
            ("slug", c.slug == t.slug),
            ("description", c.description == t.description),
        ];
        for (name, same) in fields {
            if !same {
                lines.push(format!(
                    "Category #{} [{locale}] differs in [{name}].",
                    c.id
                ));
            }
        }
    }
    Ok(lines)
}

// ---- Search --------------------------------------------------------------------------------

/// Narrows [`search`]. Without `audience`, `visibility` or `include_internal` only publicly
/// visible articles match.
#[derive(Debug, Clone, Default)]
pub struct SearchOptions {
    /// Searches that language's published versions (plus, under `fallback`, the default-language
    /// version of articles without one) and reports what was served.
    pub locale: Option<String>,
    /// What that audience may read.
    pub audience: Option<Audience>,
    /// `Public`, `Customers` (as `audience`) or `Internal` (staff-only articles only).
    pub visibility: Option<Audience>,
    /// Every published article.
    pub include_internal: bool,
    pub category_id: Option<i64>,
    /// Default `KB_SEARCH_RESULTS_LIMIT`.
    pub limit: Option<u64>,
}

/// A matching article; with [`SearchOptions::locale`], also the language served and that
/// version.
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub article: Article,
    pub served_locale: Option<String>,
    pub served: Option<ArticleTranslation>,
}

async fn filter_articles(opts: &SearchOptions) -> laravel::Result<Builder<Article>> {
    let mut query = Article::query();
    if let Some(category_id) = opts.category_id {
        query = query.filter(Article::category_id.eq(category_id));
    }
    match (opts.audience, opts.visibility) {
        (Some(audience), _) => visible_articles(query, audience).await,
        (None, Some(Audience::Internal)) => staff_only_articles(query).await,
        (None, Some(visibility)) => visible_articles(query, visibility).await,
        (None, None) if opts.include_internal => Ok(query
            .filter(Article::deleted_at.is_null() & Article::status.eq(ArticleStatus::Published))),
        (None, None) => visible_articles(query, Audience::Public).await,
    }
}

/// Matches title or content (`LIKE`, with `%` and `_` taken literally), most viewed first.
///
/// # Errors
///
/// When a query fails.
pub async fn search(query: &str, opts: &SearchOptions) -> laravel::Result<Vec<SearchResult>> {
    let config = settings();
    let limit = opts.limit.unwrap_or(config.search_results_limit);
    let articles = filter_articles(opts).await?;
    let Some(locale) = &opts.locale else {
        return Ok(articles
            .filter(any([
                Article::title.contains(query),
                Article::content.contains(query),
            ]))
            .order_by(Article::view_count.desc())
            .limit(limit)
            .get()
            .await?
            .into_iter()
            .map(|article| SearchResult {
                article,
                served_locale: None,
                served: None,
            })
            .collect());
    };
    let candidates = articles.pluck(Article::id).await?;
    let published = |locale: &str| {
        ArticleTranslation::query().filter(
            ArticleTranslation::status.eq(TranslationStatus::Published)
                & ArticleTranslation::locale.eq(locale)
                & ArticleTranslation::article_id.is_in(candidates.clone()),
        )
    };
    let matching = any([
        ArticleTranslation::title.contains(query),
        ArticleTranslation::content.contains(query),
    ]);
    let mut served: BTreeMap<i64, String> = BTreeMap::new();
    for id in published(locale)
        .filter(matching.clone())
        .pluck(ArticleTranslation::article_id)
        .await?
    {
        served.insert(id, locale.clone());
    }
    if config.missing_translation == MissingTranslation::Fallback
        && *locale != config.default_locale
    {
        let translated = published(locale)
            .pluck(ArticleTranslation::article_id)
            .await?;
        for id in published(&config.default_locale)
            .filter(matching & ArticleTranslation::article_id.is_not_in(translated))
            .pluck(ArticleTranslation::article_id)
            .await?
        {
            served.insert(id, config.default_locale.clone());
        }
    }
    if served.is_empty() {
        return Ok(Vec::new());
    }
    let found = Article::query()
        .filter(Article::id.is_in(served.keys().copied().collect::<Vec<_>>()))
        .order_by(Article::view_count.desc())
        .limit(limit)
        .get()
        .await?;
    let mut results = Vec::with_capacity(found.len());
    for article in found {
        let locale = served[&article.id].clone();
        let translation = article_translation(article.id, &locale).await?;
        results.push(SearchResult {
            article,
            served_locale: Some(locale),
            served: translation,
        });
    }
    Ok(results)
}
