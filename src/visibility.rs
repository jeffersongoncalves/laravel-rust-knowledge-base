//! The visibility rule, shared by every reader.

use std::collections::HashMap;

use laravel::db::{Builder, any};

use crate::{Article, ArticleStatus, Audience, Category};

/// The visibility values an audience may read: the public reads public, customers read public and
/// customers, staff (`Internal`) read everything.
#[must_use]
pub fn levels(audience: Audience) -> Vec<Audience> {
    match audience {
        Audience::Public => vec![Audience::Public],
        Audience::Customers => vec![Audience::Public, Audience::Customers],
        Audience::Internal => vec![Audience::Public, Audience::Customers, Audience::Internal],
    }
}

/// The ids of the categories that are active, not deleted and carry a visibility the audience may
/// read, and whose ancestors are all likewise. A missing parent or a parent cycle fails closed.
///
/// # Errors
///
/// When the query fails.
pub async fn category_ids_for(audience: Audience) -> laravel::Result<Vec<i64>> {
    let rows = Category::all().await?;
    let levels = levels(audience);
    let by_id: HashMap<i64, &Category> = rows.iter().map(|c| (c.id, c)).collect();
    let mut resolved: HashMap<i64, bool> = HashMap::new();
    for row in &rows {
        let mut walked = Vec::new();
        let mut current = row.id;
        let visible = loop {
            if let Some(&known) = resolved.get(&current) {
                break known;
            }
            let Some(category) = by_id.get(&current) else {
                break false;
            };
            if walked.contains(&current) {
                break false;
            }
            walked.push(current);
            if !levels.contains(&category.visibility)
                || !category.is_active
                || category.deleted_at.is_some()
            {
                break false;
            }
            match category.parent_id {
                None => break true,
                Some(parent) => current = parent,
            }
        };
        // Every category on the walked chain shares the outcome.
        for id in walked {
            resolved.insert(id, visible);
        }
    }
    Ok(rows
        .iter()
        .filter(|c| resolved.get(&c.id) == Some(&true))
        .map(|c| c.id)
        .collect())
}

/// Whether an article may be shown to an audience: published, not deleted, a visibility the
/// audience may read, in a category the audience may read.
///
/// # Errors
///
/// When the query fails.
pub async fn article_visible_to(article: &Article, audience: Audience) -> laravel::Result<bool> {
    if article.status != ArticleStatus::Published
        || article.deleted_at.is_some()
        || !levels(audience).contains(&article.visibility)
    {
        return Ok(false);
    }
    Ok(category_ids_for(audience)
        .await?
        .contains(&article.category_id))
}

/// Whether a category may be shown to an audience.
///
/// # Errors
///
/// When the query fails.
pub async fn category_visible_to(category: &Category, audience: Audience) -> laravel::Result<bool> {
    Ok(category_ids_for(audience).await?.contains(&category.id))
}

/// The articles that are not deleted.
pub fn articles() -> Builder<Article> {
    Article::query().filter(Article::deleted_at.is_null())
}

/// Narrows an article query to what an audience may read (see [`article_visible_to`]).
///
/// # Errors
///
/// When the category query fails.
pub async fn visible_articles(
    query: Builder<Article>,
    audience: Audience,
) -> laravel::Result<Builder<Article>> {
    let ids = category_ids_for(audience).await?;
    Ok(query.filter(
        Article::deleted_at.is_null()
            & Article::status.eq(ArticleStatus::Published)
            & Article::visibility.is_in(levels(audience))
            & Article::category_id.is_in(ids),
    ))
}

/// Narrows an article query to published articles that are not publicly visible: with
/// `visible_articles(.., Public)` it covers every published article exactly once.
///
/// # Errors
///
/// When the category query fails.
pub async fn staff_only_articles(query: Builder<Article>) -> laravel::Result<Builder<Article>> {
    let ids = category_ids_for(Audience::Public).await?;
    Ok(query.filter(
        Article::deleted_at.is_null()
            & Article::status.eq(ArticleStatus::Published)
            & any([
                Article::visibility.ne(Audience::Public),
                Article::category_id.is_not_in(ids),
            ]),
    ))
}
