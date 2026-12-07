//! Article images and files. Every article keeps them in
//! `{directory}/articles/{article uuid}/{shared|locale}` on the disk they were stored on. Content
//! refers to an asset by its uuid (an image's `data-id`, a link's `data-kb-asset`) or its path;
//! [`resolve_assets`] turns those references into current URLs.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::time::UNIX_EPOCH;

use futures_util::TryStreamExt;
use laravel::http::{IntoResponse, Request, Response};
use laravel::model::{create, update};
use laravel::str::Str;
use laravel::time::Timestamp;
use lol_html::{RewriteStrSettings, element, rewrite_str};

use crate::visibility::article_visible_to;
use crate::{Article, ArticleAsset, ArticleTranslation, AssetKind, Audience, invalid, settings};

fn extension(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/avif" => "avif",
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        "application/pdf" => "pdf",
        _ => "bin",
    }
}

fn base_name(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// A readable name from the original, a short random code and the type's extension.
fn file_name(original: &str, mime: &str) -> String {
    let base = base_name(original);
    let stem = base.rsplit_once('.').map_or(base, |(stem, _)| stem);
    let mut slug: String = stem.slug().chars().take(60).collect();
    slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() {
        slug = "file".into();
    }
    let code: String = laravel::str::uuid()
        .to_string()
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(6)
        .collect();
    format!("{slug}-{code}.{}", extension(mime))
}

fn article_directory(a: &Article) -> String {
    format!(
        "{}/articles/{}",
        settings().directory.trim_matches('/'),
        a.uuid
    )
}

/// Stores an image or file for an article. `None` (or the default locale) stores a shared asset;
/// an unconfigured locale is rejected, and so is a type or size the config doesn't accept for the
/// kind (the type is detected from the contents, not the name).
///
/// # Errors
///
/// `422` as above; a failed write.
pub async fn store_asset(
    a: &Article,
    name: &str,
    content: Vec<u8>,
    kind: AssetKind,
    locale: Option<&str>,
) -> laravel::Result<ArticleAsset> {
    let config = settings();
    let scope = match locale {
        Some(l) if !config.is_configured(l) => {
            return Err(invalid(format!("The locale [{l}] is not configured.")));
        }
        Some(l) if l != config.default_locale => Some(l.to_owned()),
        _ => None,
    };
    let mime = infer::get(&content).map_or("application/octet-stream", |t| t.mime_type());
    let (accepted, max_kb) = match kind {
        AssetKind::Image => (&config.image_types, config.image_max_size_kb),
        AssetKind::File => (&config.file_types, config.file_max_size_kb),
    };
    let size = content.len() as u64;
    if size == 0 || (max_kb > 0 && size > max_kb * 1024) {
        return Err(invalid(format!(
            "The file may not be empty or larger than {max_kb} kilobytes."
        )));
    }
    if !accepted.is_empty() && !accepted.iter().any(|t| t == mime) {
        return Err(invalid(format!(
            "The file must be of type: {}.",
            accepted.join(", ")
        )));
    }
    let (width, height) = match kind {
        AssetKind::Image => imagesize::blob_size(&content).map_or((None, None), |s| {
            (i32::try_from(s.width).ok(), i32::try_from(s.height).ok())
        }),
        AssetKind::File => (None, None),
    };
    let path = format!(
        "{}/{}/{}",
        article_directory(a),
        scope.as_deref().unwrap_or("shared"),
        file_name(name, mime)
    );
    laravel::storage::disk(&config.disk)?
        .put(&path, content)
        .await?;
    create!(ArticleAsset {
        uuid: laravel::str::uuid().to_string(),
        article_id: a.id,
        kind,
        locale: scope,
        disk: config.disk,
        path,
        original_name: base_name(name).to_owned(),
        mime_type: mime.to_owned(),
        size: i64::try_from(size).unwrap_or(i64::MAX),
        width,
        height,
        created_at: Timestamp::now(),
        updated_at: Timestamp::now(),
    })
    .await
}

/// An asset's current URL: through the asset route, plain when its article is publicly visible
/// and temporarily signed otherwise; the disk's own URL when the route is off. `public` skips
/// looking up the article's visibility when the caller already knows it.
///
/// # Errors
///
/// When the URL can't be built or the lookup fails.
pub async fn asset_url(asset: &ArticleAsset, public: Option<bool>) -> laravel::Result<String> {
    let config = settings();
    if !config.route {
        return laravel::storage::disk(&asset.disk)?.url(&asset.path).await;
    }
    let public = match public {
        Some(p) => p,
        None => asset_served_publicly(asset).await?,
    };
    let params = [
        ("asset", asset.uuid.clone()),
        ("name", base_name(&asset.path).to_owned()),
    ];
    if public {
        return laravel::url::route(serve_asset, params);
    }
    // Rounded up to the end of the hour, so the URL stays the same for a while and browsers
    // reuse it.
    let minutes = i64::try_from(config.signed_url_minutes.max(1)).unwrap_or(60);
    let later = laravel::now().timestamp().as_second() + minutes * 60;
    let expires = Timestamp::from_second(later - later.rem_euclid(3600) + 3599)?;
    laravel::url::temporary_signed_route(serve_asset, expires, params)
}

/// Whether anyone may open an asset: its article exists, isn't deleted and is publicly visible.
///
/// # Errors
///
/// When a query fails.
pub async fn asset_served_publicly(asset: &ArticleAsset) -> laravel::Result<bool> {
    match Article::find(asset.article_id).await? {
        Some(a) => article_visible_to(&a, Audience::Public).await,
        None => Ok(false),
    }
}

/// `GET /{route_prefix}/{asset}/{name?}`: the asset of a publicly visible article for anyone, any
/// other only with a valid signature; everything else is a `404`.
///
/// # Errors
///
/// `404` as above; a failed lookup.
pub async fn serve_asset(request: Request) -> laravel::Result<Response> {
    let uuid = request.route("asset").unwrap_or_default().to_lowercase();
    let Some(asset) = ArticleAsset::first_where(ArticleAsset::uuid.eq(uuid)).await? else {
        return Err(laravel::abort(404));
    };
    let public = asset_served_publicly(&asset).await?;
    if !public && !request.has_valid_signature() {
        return Err(laravel::abort(404));
    }
    let disk = laravel::storage::disk(&asset.disk)?;
    if !disk.exists(&asset.path).await? {
        return Err(laravel::abort(404));
    }
    let cache = if public {
        format!("public, max-age={}", settings().cache_max_age)
    } else {
        "private, no-store".to_owned()
    };
    // The file response already sends nosniff and a sandboxed CSP, so an SVG never runs scripts.
    Ok(disk
        .response(&asset.path)?
        .content_type(asset.mime_type.clone())
        .with_header("cache-control", cache))
}

/// An article's assets, oldest first.
///
/// # Errors
///
/// When the query fails.
pub async fn article_assets(article_id: i64) -> laravel::Result<Vec<ArticleAsset>> {
    ArticleAsset::query()
        .filter(ArticleAsset::article_id.eq(article_id))
        .order_by(ArticleAsset::id.asc())
        .get()
        .await
}

/// Removes an asset's row and file. Deleting an asset still in use is allowed: check
/// [`asset_usage`] first.
///
/// # Errors
///
/// When the delete fails.
pub async fn delete_asset(asset: ArticleAsset) -> laravel::Result<()> {
    let (disk, path) = (asset.disk.clone(), asset.path.clone());
    asset.delete().await?;
    laravel::storage::disk(&disk)?.delete(&path).await
}

/// Removes every asset scoped to one language of an article.
///
/// # Errors
///
/// When a delete fails.
pub async fn delete_assets_for_locale(article_id: i64, locale: &str) -> laravel::Result<()> {
    for asset in article_assets(article_id).await? {
        if asset.locale.as_deref() == Some(locale) {
            delete_asset(asset).await?;
        }
    }
    Ok(())
}

/// Removes every asset of an article and its folder on every disk they were on.
///
/// # Errors
///
/// When a delete fails.
pub async fn purge_assets(a: &Article) -> laravel::Result<()> {
    let mut disks = vec![settings().disk];
    for asset in article_assets(a.id).await? {
        if !disks.contains(&asset.disk) {
            disks.push(asset.disk.clone());
        }
        delete_asset(asset).await?;
    }
    for disk in disks {
        laravel::storage::disk(&disk)?
            .delete_directory(&article_directory(a))
            .await?;
    }
    Ok(())
}

type Handler = Box<dyn std::error::Error + Send + Sync>;

/// Turns article content into displayable HTML: every image whose `data-id` names an asset of the
/// article and every link to one (`data-kb-asset`, the asset's path, its served URL or the
/// article's folder) points at the asset's current URL. `for_public` drops images and unlinks
/// links whose asset no longer exists. Content without `img` or `a` tags is returned unchanged.
///
/// # Errors
///
/// When a query fails or a URL can't be built.
pub async fn resolve_assets(
    content: &str,
    a: &Article,
    for_public: bool,
) -> laravel::Result<String> {
    if content.is_empty() || (!content.contains("<img") && !content.contains("<a")) {
        return Ok(content.to_owned());
    }
    let assets = article_assets(a.id).await?;
    let public = settings().route && article_visible_to(a, Audience::Public).await?;
    let mut urls = HashMap::new();
    for asset in &assets {
        urls.insert(asset.uuid.clone(), asset_url(asset, Some(public)).await?);
    }
    let prefix = settings().route_prefix.trim_matches('/').to_owned();
    let out = rewrite_str(
        content,
        RewriteStrSettings {
            element_content_handlers: vec![
                element!("img[data-id]", |el| {
                    let id = el.get_attribute("data-id").unwrap_or_default();
                    let id = id.trim();
                    if id.is_empty() {
                        return Ok(()); // content from before assets
                    }
                    match urls.get(id) {
                        Some(url) => el.set_attribute("src", url)?,
                        None if for_public => el.remove(),
                        None => {}
                    }
                    Ok(())
                }),
                element!("a", |el| {
                    let Some((asset, _)) = link_reference(
                        el.get_attribute("data-kb-asset"),
                        el.get_attribute("href"),
                        &assets,
                        a,
                        &prefix,
                    ) else {
                        return Ok(()); // an ordinary link
                    };
                    match asset.and_then(|asset| urls.get(&asset.uuid)) {
                        Some(url) => el.set_attribute("href", url)?,
                        None if for_public => el.remove_and_keep_content(),
                        None => {}
                    }
                    Ok(())
                }),
            ],
            ..RewriteStrSettings::new()
        },
    )
    .map_err(|e| laravel::Error::msg(e.to_string()))?;
    Ok(out)
}

/// The languages of its article whose current content uses an asset.
///
/// # Errors
///
/// When a query fails.
pub async fn asset_usage(asset: &ArticleAsset) -> laravel::Result<Vec<String>> {
    let Some(a) = Article::find(asset.article_id).await? else {
        return Ok(Vec::new());
    };
    let (versions, assets) = scan_inputs(&a).await?;
    Ok(versions
        .into_iter()
        .filter(|(_, content)| scan(content, &assets, &a).0.contains(&asset.uuid))
        .map(|(locale, _)| locale)
        .collect())
}

/// Per language, the references in an article's current content that point at no asset of the
/// article.
///
/// # Errors
///
/// When a query fails.
pub async fn broken_references(a: &Article) -> laravel::Result<BTreeMap<String, Vec<String>>> {
    let (versions, assets) = scan_inputs(a).await?;
    let mut broken = BTreeMap::new();
    for (locale, content) in versions {
        let (_, missing) = scan(&content, &assets, a);
        if !missing.is_empty() {
            broken.insert(locale, missing);
        }
    }
    Ok(broken)
}

/// The current content of every language (the row carries the default one) and the assets.
async fn scan_inputs(a: &Article) -> laravel::Result<(Vec<(String, String)>, Vec<ArticleAsset>)> {
    let mut versions = vec![(settings().default_locale, a.content.clone())];
    let translations = ArticleTranslation::query()
        .filter(ArticleTranslation::article_id.eq(a.id))
        .order_by(ArticleTranslation::id.asc())
        .get()
        .await?;
    for t in translations {
        match versions.iter_mut().find(|(locale, _)| *locale == t.locale) {
            Some(v) => v.1 = t.content,
            None => versions.push((t.locale, t.content)),
        }
    }
    Ok((versions, article_assets(a.id).await?))
}

/// The asset uuids a piece of content uses and the references that resolve to nothing.
fn scan(content: &str, assets: &[ArticleAsset], a: &Article) -> (Vec<String>, Vec<String>) {
    let found = RefCell::new((Vec::<String>::new(), Vec::<String>::new()));
    if content.is_empty() {
        return found.into_inner();
    }
    let add = |used: bool, value: String| {
        let mut found = found.borrow_mut();
        let list = if used { &mut found.0 } else { &mut found.1 };
        if !list.contains(&value) {
            list.push(value);
        }
    };
    let prefix = settings().route_prefix.trim_matches('/').to_owned();
    let _ = rewrite_str(
        content,
        RewriteStrSettings {
            element_content_handlers: vec![
                element!("img[data-id]", |el| {
                    let id = el
                        .get_attribute("data-id")
                        .unwrap_or_default()
                        .trim()
                        .to_owned();
                    if !id.is_empty() {
                        match assets.iter().find(|asset| asset.uuid == id) {
                            Some(asset) => add(true, asset.uuid.clone()),
                            None => add(false, id),
                        }
                    }
                    Ok::<(), Handler>(())
                }),
                element!("a", |el| {
                    if let Some((asset, identifier)) = link_reference(
                        el.get_attribute("data-kb-asset"),
                        el.get_attribute("href"),
                        assets,
                        a,
                        &prefix,
                    ) {
                        match asset {
                            Some(asset) => add(true, asset.uuid.clone()),
                            None => add(false, identifier),
                        }
                    }
                    Ok(())
                }),
            ],
            ..RewriteStrSettings::new()
        },
    );
    found.into_inner()
}

fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.char_indices().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// Decodes `%XX` escapes and `+`; anything malformed stays as it was.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                        continue;
                    }
                    None => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| value.to_owned())
}

/// The asset a link points at (`None` when it is gone) and the identifier used; `None` overall for
/// an ordinary link.
fn link_reference<'a>(
    data_id: Option<String>,
    href: Option<String>,
    assets: &'a [ArticleAsset],
    a: &Article,
    prefix: &str,
) -> Option<(Option<&'a ArticleAsset>, String)> {
    let by_uuid = |id: &str| assets.iter().find(|asset| asset.uuid == id);
    if let Some(id) = data_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        return Some((by_uuid(id), id.to_owned()));
    }
    let href = href.filter(|h| !h.is_empty())?;
    let href = href.split(['?', '#']).next().unwrap_or_default();
    let href = percent_decode(href);
    // A known asset path anywhere in the URL: robust to a changed site address or disk prefix.
    if let Some(asset) = assets
        .iter()
        .find(|asset| !asset.path.is_empty() && href.contains(&asset.path))
    {
        return Some((Some(asset), asset.path.clone()));
    }
    // A served URL names the asset by its uuid.
    if !prefix.is_empty()
        && let Some((_, rest)) = href.split_once(&format!("/{prefix}/"))
    {
        let candidate = rest.split('/').next().unwrap_or_default();
        if is_uuid(candidate) {
            let id = candidate.to_lowercase();
            return Some((by_uuid(&id), id));
        }
    }
    if let Some(asset) = assets
        .iter()
        .find(|asset| !asset.uuid.is_empty() && href.contains(&format!("/{}/", asset.uuid)))
    {
        return Some((Some(asset), asset.uuid.clone()));
    }
    // The article's folder: a link to a deleted file is still reported and unlinked for readers.
    href.split_once(&format!("/articles/{}/", a.uuid))
        .map(|(_, rest)| (None, rest.to_owned()))
}

/// What [`prune_assets`] found (and removed unless it was a dry run).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PruneReport {
    /// Files under the assets directory no asset row knows.
    pub stray_files: Vec<String>,
    /// Folders of articles that no longer exist at all (soft-deleted ones keep theirs).
    pub deleted_article_folders: Vec<String>,
    /// `uuid: disk:path` of asset rows whose file is missing (never deleted).
    pub missing_files: Vec<String>,
}

/// Deletes files on the configured disk that no asset row knows and folders of articles that no
/// longer exist, leaving anything written in the past hour (an upload may still be in progress).
/// Reports asset rows whose file is missing.
///
/// # Errors
///
/// When a query or the disk fails.
pub async fn prune_assets(dry_run: bool) -> laravel::Result<PruneReport> {
    let config = settings();
    let disk = laravel::storage::disk(&config.disk)?;
    let root = format!("{}/articles", config.directory.trim_matches('/'));
    let known_paths = ArticleAsset::query().pluck(ArticleAsset::path).await?;
    // Soft-deleted articles included: they keep their folder until force-deleted.
    let known_uuids = Article::query().pluck(Article::uuid).await?;
    let cutoff = laravel::now().timestamp().as_second() - 3600;
    let mut report = PruneReport::default();

    if disk.directory_exists(&root).await? {
        let files: Vec<String> = disk.all_files(&root).try_collect().await?;
        for file in files {
            // A file in a deleted article's folder goes with its folder below.
            let relative = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .trim_start_matches('/');
            let orphaned = relative
                .split_once('/')
                .is_some_and(|(article, _)| !known_uuids.iter().any(|u| u == article));
            if orphaned || known_paths.contains(&file) || recent(&disk, &file, cutoff).await? {
                continue;
            }
            if !dry_run {
                disk.delete(&file).await?;
            }
            report.stray_files.push(file);
        }
        let folders: Vec<String> = disk.directories(&root).try_collect().await?;
        for folder in folders {
            if known_uuids.iter().any(|u| *u == base_name(&folder)) {
                continue;
            }
            let files: Vec<String> = disk.all_files(&folder).try_collect().await?;
            let mut has_recent = false;
            for file in &files {
                has_recent |= recent(&disk, file, cutoff).await?;
            }
            if has_recent {
                continue;
            }
            if !dry_run {
                disk.delete_directory(&folder).await?;
            }
            report.deleted_article_folders.push(folder);
        }
    }

    for asset in ArticleAsset::query()
        .order_by(ArticleAsset::id.asc())
        .get()
        .await?
    {
        if !laravel::storage::disk(&asset.disk)?
            .exists(&asset.path)
            .await?
        {
            report
                .missing_files
                .push(format!("{}: {}:{}", asset.uuid, asset.disk, asset.path));
        }
    }
    Ok(report)
}

/// Whether a file was written after `cutoff` (Unix seconds).
async fn recent(disk: &laravel::storage::Disk, file: &str, cutoff: i64) -> laravel::Result<bool> {
    Ok(disk.last_modified(file).await?.is_some_and(|modified| {
        modified
            .duration_since(UNIX_EPOCH)
            .is_ok_and(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX) > cutoff)
    }))
}

/// What [`move_assets`] moved (`source:path → target:path`) and could not move.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MoveReport {
    pub moved: Vec<String>,
    pub failed: Vec<String>,
}

/// Moves every asset stored on another disk to the configured one, keeping its path. Each file is
/// copied, the row updated, and only then the old file removed, so an interrupted run leaves every
/// asset working; a file already on the target (from such a run) only gets its row updated.
///
/// # Errors
///
/// When a query fails; a file that can't be moved is reported in `failed` instead.
pub async fn move_assets(dry_run: bool) -> laravel::Result<MoveReport> {
    let target_name = settings().disk;
    let target = laravel::storage::disk(&target_name)?;
    let mut report = MoveReport::default();
    let assets = ArticleAsset::query()
        .filter(ArticleAsset::disk.ne(target_name.clone()))
        .order_by(ArticleAsset::id.asc())
        .get()
        .await?;
    for mut asset in assets {
        let line = format!(
            "{}:{} → {target_name}:{}",
            asset.disk, asset.path, asset.path
        );
        if dry_run {
            report.moved.push(line);
            continue;
        }
        let source = laravel::storage::disk(&asset.disk)?;
        let copied = async {
            if source.exists(&asset.path).await? {
                source.copy_to_disk(&target, &asset.path).await?;
                Ok(true)
            } else if target.exists(&asset.path).await? {
                Ok(false) // already moved by an interrupted run: only the row is left
            } else {
                Err(laravel::Error::msg("the file is missing"))
            }
        }
        .await;
        match copied {
            Ok(copied) => {
                let path = asset.path.clone();
                update!(asset {
                    disk: target_name.clone(),
                })
                .await?;
                if copied {
                    source.delete(&path).await?;
                }
                report.moved.push(line);
            }
            Err(e) => report
                .failed
                .push(format!("{}:{}: {e}", asset.disk, asset.path)),
        }
    }
    Ok(report)
}
