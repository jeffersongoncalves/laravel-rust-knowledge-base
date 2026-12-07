//! The help-center read API. Every function serves one audience (`Public`, or what the app passes
//! for a signed-in reader) and goes through the visibility rule and the translation resolver, so
//! anything the audience may not read is not found, never partially.

use std::collections::{BTreeMap, HashMap};

use crate::content::{
    ResolvedArticle, ResolvedCategory, ResolvedCollection, SearchOptions, SearchResult,
    collection_article_ids, resolve_article, resolve_article_by_slug, resolve_category,
    resolve_category_by_slug, resolve_collection_by_slug, search,
};
use crate::visibility::{category_ids_for, visible_articles};
use crate::{
    Article, ArticleRelation, ArticleTranslation, Audience, Category, MissingTranslation,
    TranslationStatus, settings,
};

/// A category of the tree resolved for a language, with its number of articles the audience may
/// read and its readable children.
#[derive(Debug, Clone)]
pub struct CategoryNode {
    pub category: ResolvedCategory,
    pub articles_count: usize,
    pub children: Vec<CategoryNode>,
}

impl CategoryNode {
    /// The name in the served language.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.category.translation.name
    }
}

/// A category with its readable children and articles.
#[derive(Debug, Clone)]
pub struct CategoryPage {
    pub category: ResolvedCategory,
    /// The served slug when it isn't the requested one.
    pub redirect_slug: Option<String>,
    pub children: Vec<CategoryNode>,
    pub articles: Vec<ResolvedArticle>,
}

/// An article with the languages it can be read in (locale => slug), its category breadcrumb
/// (root first) and its readable related articles.
#[derive(Debug, Clone)]
pub struct ArticlePage {
    pub article: ResolvedArticle,
    pub is_fallback: bool,
    pub redirect_slug: Option<String>,
    pub alternates: BTreeMap<String, String>,
    pub breadcrumb: Vec<ResolvedCategory>,
    pub related: Vec<ResolvedArticle>,
}

/// An active collection with its readable articles in order.
#[derive(Debug, Clone)]
pub struct CollectionPage {
    pub collection: ResolvedCollection,
    pub is_fallback: bool,
    pub redirect_slug: Option<String>,
    pub articles: Vec<ResolvedArticle>,
}

fn redirect(served: &str, requested: &str) -> Option<String> {
    (served != requested).then(|| served.to_owned())
}

/// The category tree the audience may read in a language.
///
/// # Errors
///
/// When a query fails.
pub async fn help_categories(
    locale: &str,
    audience: Audience,
) -> laravel::Result<Vec<CategoryNode>> {
    let nodes = category_index(locale, audience).await?;
    let roots = nodes.iter().filter(|n| {
        n.category
            .model
            .parent_id
            .is_none_or(|parent| !nodes.iter().any(|p| p.category.model.id == parent))
    });
    Ok(roots
        .map(|n| CategoryNode {
            children: children_of(&nodes, n.category.model.id),
            ..n.clone()
        })
        .collect())
}

/// A category by slug (any language) with its children and articles; `None` when the audience may
/// not read it.
///
/// # Errors
///
/// When a query fails.
pub async fn help_category(
    slug: &str,
    locale: &str,
    audience: Audience,
) -> laravel::Result<Option<CategoryPage>> {
    let Some(resolved) = resolve_category_by_slug(slug, locale, audience).await? else {
        return Ok(None);
    };
    let children = children_of(&category_index(locale, audience).await?, resolved.model.id);
    let articles = visible_articles(
        Article::query().filter(Article::category_id.eq(resolved.model.id)),
        audience,
    )
    .await?
    .order_by(Article::sort_order.asc())
    .order_by(Article::created_at.desc())
    .get()
    .await?;
    Ok(Some(CategoryPage {
        redirect_slug: redirect(&resolved.slug, slug),
        category: resolved,
        children,
        articles: resolve_articles(articles, locale, audience).await?,
    }))
}

/// An article by slug (any language); `None` when the audience may not read it.
///
/// # Errors
///
/// When a query fails.
pub async fn help_article(
    slug: &str,
    locale: &str,
    audience: Audience,
) -> laravel::Result<Option<ArticlePage>> {
    let Some(resolved) = resolve_article_by_slug(slug, locale, audience).await? else {
        return Ok(None);
    };
    let mut alternates = BTreeMap::new();
    for candidate in settings().locales {
        if let Some(item) = resolve_article(&resolved.model, &candidate, audience).await?
            && item.locale == candidate
        {
            alternates.insert(candidate, item.slug);
        }
    }
    // Breadcrumb: walk up the parents, stopping on a cycle.
    let mut breadcrumb = Vec::new();
    let mut seen = Vec::new();
    let mut next = Some(resolved.model.category_id);
    while let Some(id) = next {
        if seen.contains(&id) {
            break;
        }
        seen.push(id);
        let Some(category) = Category::find(id).await? else {
            break;
        };
        if category.deleted_at.is_some() {
            break;
        }
        if let Some(item) = resolve_category(&category, locale, audience).await? {
            breadcrumb.insert(0, item);
        }
        next = category.parent_id;
    }
    let related_ids = ArticleRelation::query()
        .filter(ArticleRelation::article_id.eq(resolved.model.id))
        .order_by(ArticleRelation::sort_order.asc())
        .pluck(ArticleRelation::related_article_id)
        .await?;
    Ok(Some(ArticlePage {
        is_fallback: resolved.locale != locale,
        redirect_slug: redirect(&resolved.slug, slug),
        related: articles_in_order(&related_ids, locale, audience).await?,
        article: resolved,
        alternates,
        breadcrumb,
    }))
}

/// An active collection by slug (any language); `None` when there is none.
///
/// # Errors
///
/// When a query fails.
pub async fn help_collection(
    slug: &str,
    locale: &str,
    audience: Audience,
) -> laravel::Result<Option<CollectionPage>> {
    let Some(resolved) = resolve_collection_by_slug(slug, locale).await? else {
        return Ok(None);
    };
    let ids = collection_article_ids(resolved.model.id).await?;
    Ok(Some(CollectionPage {
        is_fallback: resolved.locale != locale,
        redirect_slug: redirect(&resolved.slug, slug),
        articles: articles_in_order(&ids, locale, audience).await?,
        collection: resolved,
    }))
}

/// Searches one language for what the audience may read (`limit: None` = configured).
///
/// # Errors
///
/// When a query fails.
pub async fn help_search(
    query: &str,
    locale: &str,
    limit: Option<u64>,
    audience: Audience,
) -> laravel::Result<Vec<SearchResult>> {
    search(
        query,
        &SearchOptions {
            locale: Some(locale.to_owned()),
            audience: Some(audience),
            limit,
            ..SearchOptions::default()
        },
    )
    .await
}

/// Every readable category resolved for the language, without children, by `sort_order`.
async fn category_index(locale: &str, audience: Audience) -> laravel::Result<Vec<CategoryNode>> {
    let ids = category_ids_for(audience).await?;
    let categories = Category::query()
        .filter(Category::id.is_in(ids))
        .order_by(Category::sort_order.asc())
        .order_by(Category::id.asc())
        .get()
        .await?;
    let counts = article_counts(locale, audience).await?;
    let mut order = Vec::new();
    for c in categories {
        if let Some(item) = resolve_category(&c, locale, audience).await? {
            order.push(CategoryNode {
                articles_count: counts.get(&c.id).copied().unwrap_or(0),
                category: item,
                children: Vec::new(),
            });
        }
    }
    Ok(order)
}

/// The nodes under `parent` with their subtrees, in `nodes` order. The visible ids never hold a
/// parent cycle (it fails closed), so the recursion ends.
fn children_of(nodes: &[CategoryNode], parent: i64) -> Vec<CategoryNode> {
    nodes
        .iter()
        .filter(|n| n.category.model.parent_id == Some(parent))
        .map(|n| CategoryNode {
            children: children_of(nodes, n.category.model.id),
            ..n.clone()
        })
        .collect()
}

/// The number of readable articles directly in each category that a reader of the language gets
/// (under `hide`, only those with a published version in it).
async fn article_counts(locale: &str, audience: Audience) -> laravel::Result<HashMap<i64, usize>> {
    let mut query = visible_articles(Article::query(), audience).await?;
    if settings().missing_translation == MissingTranslation::Hide {
        let translated = ArticleTranslation::query()
            .filter(
                ArticleTranslation::locale.eq(locale)
                    & ArticleTranslation::status.eq(TranslationStatus::Published),
            )
            .pluck(ArticleTranslation::article_id)
            .await?;
        query = query.filter(Article::id.is_in(translated));
    }
    let mut counts = HashMap::new();
    for id in query.pluck(Article::category_id).await? {
        *counts.entry(id).or_insert(0) += 1;
    }
    Ok(counts)
}

/// The readable articles among `ids`, in the order of `ids`.
async fn articles_in_order(
    ids: &[i64],
    locale: &str,
    audience: Audience,
) -> laravel::Result<Vec<ResolvedArticle>> {
    let mut articles = visible_articles(
        Article::query().filter(Article::id.is_in(ids.to_vec())),
        audience,
    )
    .await?
    .get()
    .await?;
    articles.sort_by_key(|a| ids.iter().position(|id| *id == a.id));
    resolve_articles(articles, locale, audience).await
}

async fn resolve_articles(
    articles: Vec<Article>,
    locale: &str,
    audience: Audience,
) -> laravel::Result<Vec<ResolvedArticle>> {
    let mut resolved = Vec::new();
    for a in articles {
        if let Some(item) = resolve_article(&a, locale, audience).await? {
            resolved.push(item);
        }
    }
    Ok(resolved)
}
