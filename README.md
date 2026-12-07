![Laravel Rust Knowledge Base](banners/laravel-rust-knowledge-base.png)

# Laravel Rust Knowledge Base

[![Release](https://img.shields.io/github/v/release/jeffersongoncalves/laravel-rust-knowledge-base?style=flat-square)](https://github.com/jeffersongoncalves/laravel-rust-knowledge-base/releases)
[![Tests](https://img.shields.io/github/actions/workflow/status/jeffersongoncalves/laravel-rust-knowledge-base/tests.yml?branch=main&label=tests&style=flat-square)](https://github.com/jeffersongoncalves/laravel-rust-knowledge-base/actions/workflows/tests.yml)
[![License](https://img.shields.io/github/license/jeffersongoncalves/laravel-rust-knowledge-base?style=flat-square)](LICENSE.md)

A multilingual knowledge base for [Laravel for Rust](https://laravel.com/rust). It covers:

- **A category tree** with icons, ordering and an active flag.
- **Articles** with a draft, published and archived lifecycle, SEO fields, a view counter, a version history, "was this helpful?" feedback and related articles.
- **Collections:** curated, ordered lists of articles.
- **Languages:** one version per configured locale. The default language is authoritative, and versions in other languages are flagged as outdated when it changes.
- **Audiences:** one visibility rule (public, customers, internal) that also covers the category tree.
- **A help-center read API** that resolves every page for a language and an audience.
- **Article images and files,** served through a route that checks the article's visibility on every request.

Rust port of [jeffersongoncalves/laravel-knowledge-base](https://github.com/jeffersongoncalves/laravel-knowledge-base).

> Laravel for Rust is in beta (0.x). This crate follows it and may break with it until 1.0.

## Installation

```toml
[dependencies]
laravel-rust-knowledge-base = { git = "https://github.com/jeffersongoncalves/laravel-rust-knowledge-base" }
```

```rust
use laravel_rust_knowledge_base::KnowledgeBaseServiceProvider;

.with_providers(|providers| {
    providers.add(KnowledgeBaseServiceProvider);
})
```

Run `migrate`. The tables are prefixed with `kb_`.

## Configuration

| Env | Default |
|---|---|
| `KB_LOCALES` | `en` (comma separated) |
| `KB_DEFAULT_LOCALE` | `en` (the authoritative language; must be in `KB_LOCALES`, or the app doesn't boot) |
| `KB_MISSING_TRANSLATION` | `fallback` (serve the default language) or `hide` |
| `KB_DEFAULT_VISIBILITY` | `public` |
| `KB_VERSIONING` / `KB_FEEDBACK` / `KB_TRACK_VIEWS` | `true` |
| `KB_SEARCH_RESULTS_LIMIT` | `20` |
| `KB_ATTACHMENTS_DISK` | `local` |
| `KB_ATTACHMENTS_DIRECTORY` | `knowledge-base` |
| `KB_ATTACHMENTS_ROUTE` | `true` (`false`: links use the disk's own URLs, so the disk must be public) |
| `KB_ATTACHMENTS_ROUTE_PREFIX` | `knowledge-base/assets` |
| `KB_ATTACHMENTS_SIGNED_URL_MINUTES` | `30` (rounded up to the end of the hour) |
| `KB_ATTACHMENTS_CACHE_MAX_AGE` | `3600` seconds, for public assets |
| `KB_ATTACHMENTS_IMAGES_MAX_SIZE` / `KB_ATTACHMENTS_FILES_MAX_SIZE` | `5120` / `10240` KB (`0` = no limit) |

The accepted types (JPEG, PNG and WebP images; PDF files) are fields of `KnowledgeBaseConfig`, which you can change in your app's config. The type is detected from the contents, not the file name.

## Usage

Write through the package functions: they keep each row and its default-language version in sync. Reading through the models is fine.

```rust
use laravel_rust_knowledge_base::*;

let author = Ref::new("users", user.id);

let guides = create_category(NewCategory::new("Guides")).await?;            // slug "guides"
put_category_translation(guides.id, "de", Label::new("Anleitungen", "anleitungen")).await?;

let mut article = create_article(NewArticle::new(guides.id, "Install", "<p>…</p>"), &author).await?;
publish_article(&mut article).await?;

// Change the row, then save it. `update_article` also records a version and can flag
// the other languages as outdated.
article.content = "<p>v2</p>".into();
update_article(&mut article, &author, Some("Clarified step 2"), true).await?;

put_article_translation(
    article.id,
    "de",
    ArticleText::new("Installation", "installation", "<p>…</p>"),
    TranslationStatus::Published,
)
.await?;
let stale = outdated_translations("de").await?;

add_feedback(&mut article, true, Some(&author), None, Some("203.0.113.9")).await?;
```

A slug is unique across every language. A taken slug, an unconfigured locale or deleting the default-language version fails with `422`.

### Help center

Every reader goes through one visibility rule. An article is readable when all of these hold:

- it is published and not deleted;
- its visibility is one the audience may read (`Public` reads public, `Customers` reads public and customers, `Internal` reads everything);
- its category, and every ancestor of it, is active, not deleted and readable by the audience.

```rust
let tree = help_categories("de", Audience::Public).await?;
let page = help_category("guides", "de", Audience::Public).await?;   // None when hidden
let page = help_article("install", "de", Audience::Customers).await?;
let page = help_collection("onboarding", "de", Audience::Public).await?;
let hits = help_search("install", "de", None, Audience::Public).await?;
```

A slug in any language finds the page. `redirect_slug` is set when the served slug differs, so you can redirect to the canonical URL. An article page also carries `alternates` (locale => slug), the category `breadcrumb` and the readable `related` articles. Under `fallback`, a language without a published version gets the default one and `is_fallback`; under `hide` it gets nothing.

`search` matches the title or content with `LIKE`, taking `%` and `_` literally. Its `SearchOptions` filter by audience, staff-only visibility, category and language.

### Assets

```rust
let image = store_asset(&article, "diagram.png", bytes, AssetKind::Image, None).await?;       // shared
let manual = store_asset(&article, "handbuch.pdf", pdf, AssetKind::File, Some("de")).await?;

let html = resolve_assets(&article.content, &article, true).await?;
```

Assets live in `{directory}/articles/{article uuid}/{shared|locale}`. Content refers to them by uuid (`<img data-id="…">`, `<a data-kb-asset="…">`) or by path. `resolve_assets` points every reference at the asset's current URL. With `for_public`, it drops images and unlinks links whose asset is gone.

`GET /{prefix}/{asset}/{name?}` serves the asset of a publicly visible article to anyone, with `public, max-age`. Any other asset needs a temporary signed URL (`asset_url`) and is sent `private, no-store`. Everything else is a `404`. Responses send `nosniff` and a sandboxed CSP.

Other helpers:

- `asset_usage` lists the languages that use an asset.
- `broken_references` lists, per language, the references that point at nothing.
- Deleting a version deletes its language's assets, and `force_delete_article` removes the article's folder.

### Commands

| Command | What it does |
|---|---|
| `kb:verify-translations` | Lists every article and category that differs from its default-language version; fails when there is one. |
| `kb:prune-assets [--dry-run]` | Deletes files no asset row knows and folders of articles that no longer exist (soft-deleted ones keep theirs). Leaves anything written in the past hour and reports rows whose file is missing. |
| `kb:move-assets [--dry-run]` | Moves every asset to `KB_ATTACHMENTS_DISK`, keeping its path: copy, update the row, then delete the old file. |

## Differences from the PHP package

- **Functions instead of model events.** Mirroring, versioning and outdated flags happen in the package functions, so writing the tables directly skips them.
- **No swappable models, contracts or table prefix.** The tables are always `kb_*`.
- **No events** (`ArticleCreated`, `ArticlePublished`, `FeedbackReceived`): act on the function's result instead.
- **Search is `LIKE` on every driver.** There is no full-text index and no `search_languages`.
- **Authors, editors and feedback users are `Ref`s,** a morph type and a numeric id.
- **Soft deletes are a `deleted_at` column** that the readers filter. `delete_article` and `delete_category` set it.
- **One migration** creates the final schema.
- **The asset route has no configurable middleware.** `kb:move-assets` doesn't detect two disk names that point at the same storage.
- **`kb:prune-assets`** reports a file inside a deleted article's folder only with its folder, not also as a stray file.
- No translated enum labels and no Boost guidelines.

## Testing

```bash
cargo test
```

## License

The MIT License (MIT). See [LICENSE](LICENSE.md).
