use std::collections::BTreeMap;

use laravel::config::Env;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel_rust_knowledge_base::{
    Article, ArticleAsset, ArticleRelation, ArticleStatus, ArticleText, AssetKind, Audience,
    Category, KnowledgeBaseConfig, KnowledgeBaseServiceProvider, Label, NewArticle, NewCategory,
    NewCollection, Ref, SearchOptions, SearchResult, TranslationStatus, add_feedback,
    add_to_collection, article_translation, article_versions, asset_url, asset_usage,
    broken_references, create_article, create_category, create_collection,
    delete_article_translation, delete_category, drift, force_delete_article, help_article,
    help_categories, help_category, help_collection, help_search, outdated_translations,
    prune_assets, publish_article, put_article_translation, put_category_translation,
    put_collection_translation, reorder_collection, resolve_assets, save_article, save_category,
    save_collection, search, store_asset, update_article, update_article_translation,
};

fn app(db: &str, extra: &[(&str, &str)]) -> Application {
    let url = format!("sqlite://target/knowledge-base-{db}.sqlite?mode=rwc");
    let mut env = vec![
        ("APP_ENV", "testing"),
        (
            "APP_KEY",
            "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        ),
        ("APP_URL", "https://example.com"),
        ("SESSION_DRIVER", "memory"),
        ("DB_CONNECTION", "primary"),
        ("DATABASE_URL", url.as_str()),
        ("KB_LOCALES", "en,de"),
    ];
    env.extend_from_slice(extra);
    Application::configure()
        .replace_env(Env::from_iter(env))
        .with_providers(|providers| {
            providers.add(KnowledgeBaseServiceProvider);
        })
        .refresh_database()
        .create()
}

fn author() -> Ref {
    Ref::new("users", 1)
}

async fn category(name: &str, parent_id: Option<i64>, visibility: Audience) -> Category {
    create_category(NewCategory {
        parent_id,
        visibility,
        ..NewCategory::new(name)
    })
    .await
    .unwrap()
}

async fn article(
    title: &str,
    content: &str,
    category_id: i64,
    visibility: Audience,
    publish: bool,
) -> Article {
    let mut a = create_article(
        NewArticle {
            visibility: Some(visibility),
            ..NewArticle::new(category_id, title, content)
        },
        &author(),
    )
    .await
    .unwrap();
    if publish {
        publish_article(&mut a).await.unwrap();
    }
    a
}

async fn translate(a: &Article, locale: &str, title: &str, slug: &str, content: &str) {
    put_article_translation(
        a.id,
        locale,
        ArticleText::new(title, slug, content),
        TranslationStatus::Published,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn translations_mirror_guard_and_history() {
    let app = app("translations", &[]);
    app.scope(async || {
        let cat = category("Getting Started", None, Audience::Public).await;
        assert_eq!(cat.slug, "getting-started");
        assert!(cat.is_active);

        let mut a = article(
            "Install Guide",
            "<p>v1</p>",
            cat.id,
            Audience::Public,
            false,
        )
        .await;
        let en = article_translation(a.id, "en").await?.unwrap();
        assert_eq!(
            (a.slug.as_str(), a.status),
            ("install-guide", ArticleStatus::Draft)
        );
        assert_eq!(
            (en.slug.as_str(), en.status),
            ("install-guide", TranslationStatus::Draft)
        );
        publish_article(&mut a).await?;
        let en = article_translation(a.id, "en").await?.unwrap();
        assert_eq!(en.status, TranslationStatus::Published);

        translate(&a, "de", "Installation", "installation", "<p>de</p>").await;
        let mut other = article("Other", "x", cat.id, Audience::Public, true).await;
        let unknown = ArticleText::new("x", "x-fr", "x");
        let result = put_article_translation(a.id, "fr", unknown, TranslationStatus::Draft).await;
        assert!(result.is_err(), "unknown locale");
        let taken = ArticleText::new("x", "installation", "x");
        let result = put_article_translation(other.id, "de", taken, TranslationStatus::Draft).await;
        assert!(result.is_err(), "taken slug");
        other.slug = "installation".into();
        assert!(
            save_article(&mut other).await.is_err(),
            "slug of another article's version"
        );

        a.content = "<p>v2</p>".into();
        update_article(&mut a, &author(), Some("content"), true).await?;
        let de = article_translation(a.id, "de").await?.unwrap();
        assert_eq!(a.current_version, 2);
        assert!(de.is_outdated && de.outdated_at.is_some());
        assert_eq!(outdated_translations("de").await?.len(), 1);

        let text = ArticleText::new("Installation", "installation", "<p>de v2</p>");
        let published = TranslationStatus::Published;
        update_article_translation(&mut a, "de", text, published, &author(), None).await?;
        let de = article_translation(a.id, "de").await?.unwrap();
        assert!(!de.is_outdated);
        assert_eq!(a.current_version, 3);
        let versions = article_versions(a.id).await?;
        assert_eq!(versions.len(), 3);
        assert_eq!(versions[0].change_notes.as_deref(), Some("Initial version"));
        assert_eq!(versions[2].locale.as_deref(), Some("de"));

        // Writing the default-language version writes the article row.
        let text = ArticleText::new("Install guide v2", "install-guide", "<p>v2</p>");
        put_article_translation(a.id, "en", text, TranslationStatus::Draft).await?;
        a.refresh().await?;
        assert_eq!(a.title, "Install guide v2");
        assert_eq!(
            a.status,
            ArticleStatus::Published,
            "the article decides the status"
        );
        let en = article_translation(a.id, "en").await?.unwrap();
        assert_eq!(en.status, TranslationStatus::Published);
        assert!(
            delete_article_translation(en).await.is_err(),
            "authoritative version"
        );

        app.command("kb:verify-translations")
            .await
            .assert_successful();
        Article::query()
            .filter(Article::id.eq(a.id))
            .update()
            .title("drifted".to_owned())
            .await?;
        let expected = vec![format!("Article #{} [en] differs in [title].", a.id)];
        assert_eq!(drift().await?, expected);
        app.command("kb:verify-translations").await.assert_failed();

        let feedback = add_feedback(&mut a, true, None, Some("great"), Some("127.0.0.1")).await?;
        assert_eq!(a.helpful_count, 1);
        assert!(feedback.user_id.is_none());
        Ok::<(), laravel::Error>(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn help_center() {
    let app = app("help", &[]);
    app.scope(async || {
        let mut guides = category("Guides", None, Audience::Public).await;
        let label = Label::new("Anleitungen", "anleitungen");
        put_category_translation(guides.id, "de", label).await?;
        let staff = category("Staff Tools", Some(guides.id), Audience::Internal).await;
        let mut old = category("Old", None, Audience::Public).await;
        old.is_active = false;
        save_category(&mut old).await?;

        let first = article("First", "<p>first</p>", guides.id, Audience::Public, true).await;
        translate(&first, "de", "Erste", "erste", "<p>erste</p>").await;
        let customers = article("For Customers", "c", guides.id, Audience::Customers, true).await;
        let internal = article("Staff Only", "s", staff.id, Audience::Public, true).await;
        let draft = article("Draft", "d", guides.id, Audience::Public, false).await;
        let inactive = article("Old One", "o", old.id, Audience::Public, true).await;
        for (sort_order, related_article_id) in [(0, internal.id), (1, customers.id)] {
            create!(ArticleRelation {
                article_id: first.id,
                related_article_id,
                sort_order,
            })
            .await?;
        }

        let roots = help_categories("en", Audience::Public).await?;
        assert_eq!(roots.len(), 1);
        assert_eq!((roots[0].name(), roots[0].articles_count), ("Guides", 1));
        assert!(roots[0].children.is_empty());
        let roots = help_categories("de", Audience::Internal).await?;
        assert_eq!(roots.len(), 1);
        assert_eq!(
            (roots[0].name(), roots[0].articles_count),
            ("Anleitungen", 2)
        );
        assert_eq!(roots[0].children.len(), 1);
        assert_eq!(roots[0].children[0].articles_count, 1);
        assert_eq!(roots[0].children[0].category.locale, "en");

        let page = help_article("first", "de", Audience::Public)
            .await?
            .unwrap();
        let served = (page.article.locale.as_str(), page.article.slug.as_str());
        assert_eq!(served, ("de", "erste"));
        assert_eq!(page.redirect_slug.as_deref(), Some("erste"));
        assert!(!page.is_fallback);
        let alternates = BTreeMap::from([
            ("de".to_owned(), "erste".to_owned()),
            ("en".to_owned(), "first".to_owned()),
        ]);
        assert_eq!(page.alternates, alternates);
        assert_eq!(page.breadcrumb.len(), 1);
        assert_eq!(page.breadcrumb[0].translation.name, "Anleitungen");
        assert!(page.related.is_empty());

        let page = help_article("erste", "de", Audience::Customers)
            .await?
            .unwrap();
        assert!(page.redirect_slug.is_none());
        assert_eq!(page.related.len(), 1);
        let related = (page.related[0].model.id, page.related[0].locale.as_str());
        assert_eq!(related, (customers.id, "en"));
        let page = help_article("for-customers", "de", Audience::Customers)
            .await?
            .unwrap();
        assert!(page.is_fallback);
        assert_eq!(page.article.locale, "en");

        for (slug, audience) in [
            ("for-customers", Audience::Public),
            ("staff-only", Audience::Customers),
            (draft.slug.as_str(), Audience::Internal),
            (inactive.slug.as_str(), Audience::Internal),
            ("nope", Audience::Internal),
        ] {
            let page = help_article(slug, "en", audience).await?;
            assert!(page.is_none(), "{slug} for {audience}");
        }
        let page = help_article("staff-only", "en", Audience::Internal)
            .await?
            .unwrap();
        assert_eq!(page.breadcrumb.len(), 2);
        assert_eq!(page.breadcrumb[0].model.id, guides.id);

        let page = help_category("guides", "de", Audience::Public)
            .await?
            .unwrap();
        assert_eq!(page.redirect_slug.as_deref(), Some("anleitungen"));
        assert_eq!(page.articles.len(), 1);
        assert_eq!(page.articles[0].slug, "erste");
        let hidden = help_category("staff-tools", "en", Audience::Public).await?;
        assert!(hidden.is_none());

        delete_category(&mut guides).await?;
        let roots = help_categories("en", Audience::Internal).await?;
        assert!(roots.is_empty(), "deleted subtree");
        Ok::<(), laravel::Error>(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn missing_translation_hide() {
    let app = app("hide", &[("KB_MISSING_TRANSLATION", "hide")]);
    app.scope(async || {
        let guides = category("Guides", None, Audience::Public).await;
        let translated = article("Translated", "t", guides.id, Audience::Public, true).await;
        translate(&translated, "de", "Übersetzt", "uebersetzt", "t").await;
        article("English Only", "e", guides.id, Audience::Public, true).await;

        let page = help_article("english-only", "de", Audience::Public).await?;
        assert!(page.is_none());
        let roots = help_categories("de", Audience::Public).await?;
        assert!(roots.is_empty(), "category without a de version");
        let roots = help_categories("en", Audience::Public).await?;
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].articles_count, 2);
        Ok::<(), laravel::Error>(())
    })
    .await
    .unwrap();
}

#[test]
fn a_default_locale_outside_the_locales_is_invalid() {
    let config = KnowledgeBaseConfig {
        default_locale: "de".into(),
        ..KnowledgeBaseConfig::default()
    };
    assert!(config.validate().is_err());
    assert!(KnowledgeBaseConfig::default().validate().is_ok());
}

fn titles(results: &[SearchResult]) -> Vec<String> {
    results
        .iter()
        .map(|r| match (&r.served_locale, &r.served) {
            (Some(locale), Some(t)) => format!("{locale}:{}", t.title),
            _ => r.article.title.clone(),
        })
        .collect()
}

#[tokio::test]
async fn searches_literally_per_audience_and_language() {
    let app = app("search", &[]);
    app.scope(async || {
        let guides = category("Guides", None, Audience::Public).await;
        let content = "Works 100% of the time";
        let install = article("Install", content, guides.id, Audience::Public, true).await;
        translate(
            &install,
            "de",
            "Installation",
            "installation",
            "Funktioniert immer",
        )
        .await;
        article(
            "Upgrade",
            "Also 100% reliable",
            guides.id,
            Audience::Public,
            true,
        )
        .await;
        article(
            "Secret",
            "100% internal",
            guides.id,
            Audience::Internal,
            true,
        )
        .await;

        let public = SearchOptions::default();
        assert_eq!(search("100%", &public).await?.len(), 2);
        assert!(search("100_", &public).await?.is_empty(), "_ is literal");
        let everything = SearchOptions {
            include_internal: true,
            ..SearchOptions::default()
        };
        assert_eq!(search("100%", &everything).await?.len(), 3);
        let staff = SearchOptions {
            visibility: Some(Audience::Internal),
            ..SearchOptions::default()
        };
        assert_eq!(titles(&search("100%", &staff).await?), ["Secret"]);
        let found = help_search("funktioniert", "de", None, Audience::Public).await?;
        assert_eq!(titles(&found), ["de:Installation"]);
        // "Install" has a de version that doesn't match, so only "Upgrade" falls back to en.
        let found = help_search("100%", "de", None, Audience::Public).await?;
        assert_eq!(titles(&found), ["en:Upgrade"]);
        Ok::<(), laravel::Error>(())
    })
    .await
    .unwrap();
}

/// A PNG header with a 2x3 IHDR: enough for type and size detection.
fn png() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    bytes.extend_from_slice(&[0, 0, 0, 2, 0, 0, 0, 3, 8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

fn path_of(url: &str) -> &str {
    url.strip_prefix("https://example.com").unwrap_or(url)
}

fn served_url(asset: &ArticleAsset) -> String {
    format!(
        "https://example.com/knowledge-base/assets/{}/{}",
        asset.uuid,
        asset.path.rsplit('/').next().unwrap_or_default()
    )
}

#[tokio::test]
async fn assets_are_stored_resolved_served_and_purged() {
    let app = app("assets", &[]);
    app.scope(async || {
        let disk = laravel::storage::fake("local")?;
        let guides = category("Guides", None, Audience::Public).await;
        let mut a = article("With Assets", "x", guides.id, Audience::Public, true).await;
        translate(&a, "de", "Mit Dateien", "mit-dateien", "x").await;

        let logo = store_asset(&a, "My Logo.png", png(), AssetKind::Image, Some("en")).await?;
        assert!(logo.locale.is_none());
        let prefix = format!("knowledge-base/articles/{}/shared/my-logo-", a.uuid);
        assert!(logo.path.starts_with(&prefix), "{}", logo.path);
        assert!(logo.path.ends_with(".png"), "{}", logo.path);
        assert_eq!((logo.width, logo.height), (Some(2), Some(3)));
        assert_eq!(logo.mime_type, "image/png");
        assert_eq!(logo.original_name, "My Logo.png");
        disk.assert_exists(&logo.path).await;
        let pdf = b"%PDF-1.4\n%test\n".to_vec();
        let doc = store_asset(&a, "manual.pdf", pdf, AssetKind::File, Some("de")).await?;
        assert_eq!(doc.locale.as_deref(), Some("de"));
        assert!(doc.path.contains("/de/manual-"));
        let script = b"<script>alert(1)</script>".to_vec();
        let result = store_asset(&a, "evil.png", script, AssetKind::Image, None).await;
        assert!(result.is_err(), "text as an image");
        let pdf = b"%PDF-1.4\n".to_vec();
        let result = store_asset(&a, "x.pdf", pdf, AssetKind::File, Some("fr")).await;
        assert!(result.is_err(), "unknown locale");

        let content = format!(
            "<p>See <img data-id=\"{}\" src=\"old.png\"> <img data-id=\"gone-image\">\
             <a href=\"/storage/{}?download=1\">manual</a> \
             <a href=\"https://cdn.test/knowledge-base/articles/{}/shared/removed.pdf\">removed <b>file</b></a> \
             <a href=\"https://laravel.com\">laravel</a></p>",
            logo.uuid, doc.path, a.uuid
        );
        let (logo_url, doc_url) = (served_url(&logo), served_url(&doc));
        let want = format!(
            "<p>See <img data-id=\"{}\" src=\"{logo_url}\"> <a href=\"{doc_url}\">manual</a> \
             removed <b>file</b> <a href=\"https://laravel.com\">laravel</a></p>",
            logo.uuid
        );
        assert_eq!(resolve_assets(&content, &a, true).await?, want);
        assert_eq!(resolve_assets("<p>plain</p>", &a, true).await?, "<p>plain</p>");

        a.content = content;
        save_article(&mut a).await?;
        let expected = BTreeMap::from([(
            "en".to_owned(),
            vec!["gone-image".to_owned(), "shared/removed.pdf".to_owned()],
        )]);
        assert_eq!(broken_references(&a).await?, expected);
        assert_eq!(asset_usage(&doc).await?, ["en"]);

        app.get(path_of(&logo_url))
            .await
            .assert_ok()
            .assert_header("content-type", "image/png")
            .assert_header("cache-control", "public, max-age=3600")
            .assert_header("x-content-type-options", "nosniff");

        a.visibility = Audience::Internal;
        save_article(&mut a).await?;
        app.get(path_of(&logo_url)).await.assert_status(404);
        let signed = asset_url(&logo, None).await?;
        assert!(signed.contains("signature="), "{signed}");
        app.get(path_of(&signed))
            .await
            .assert_ok()
            .assert_header("cache-control", "private, no-store");
        let tampered = signed.replace("signature=", "signature=x");
        app.get(path_of(&tampered)).await.assert_status(404);

        let de = article_translation(a.id, "de").await?.unwrap();
        delete_article_translation(de).await?;
        disk.assert_missing(&doc.path).await;
        disk.assert_exists(&logo.path).await;
        force_delete_article(a).await?;
        disk.assert_missing(&logo.path).await;
        assert_eq!(ArticleAsset::query().count().await?, 0);
        Ok::<(), laravel::Error>(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn prunes_stray_files_and_reports_missing_ones() {
    let app = app("prune", &[]);
    app.scope(async || {
        let disk = laravel::storage::fake("local")?;
        let guides = category("Guides", None, Audience::Public).await;
        let a = article("Kept", "x", guides.id, Audience::Public, true).await;
        let logo = store_asset(&a, "logo.png", png(), AssetKind::Image, None).await?;
        let gone = store_asset(&a, "gone.png", png(), AssetKind::Image, None).await?;
        disk.delete(&gone.path).await?;
        let stray = format!("knowledge-base/articles/{}/shared/stray.txt", a.uuid);
        disk.put(&stray, "x").await?;
        let orphan = "knowledge-base/articles/00000000-0000-0000-0000-000000000000";
        let orphan_file = format!("{orphan}/shared/old.png");
        disk.put(&orphan_file, "x").await?;

        // Anything written in the past hour may be an upload in progress.
        let report = prune_assets(true).await?;
        assert!(report.stray_files.is_empty());
        assert!(report.deleted_article_folders.is_empty());
        let missing = format!("{}: local:{}", gone.uuid, gone.path);
        assert_eq!(report.missing_files, [missing]);

        app.travel(2.hours());
        let report = prune_assets(true).await?;
        assert_eq!(report.stray_files, [stray.as_str()]);
        assert_eq!(report.deleted_article_folders, [orphan]);
        disk.assert_exists(&stray).await;

        app.command("kb:prune-assets").await.assert_successful();
        disk.assert_missing(&stray).await;
        disk.assert_missing(&orphan_file).await;
        disk.assert_exists(&logo.path).await;
        Ok::<(), laravel::Error>(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn collections_are_ordered_translated_and_filtered() {
    let app = app("collections", &[]);
    app.scope(async || {
        let guides = category("Guides", None, Audience::Public).await;
        let one = article("One", "1", guides.id, Audience::Public, true).await;
        let two = article("Two", "2", guides.id, Audience::Public, true).await;
        let secret = article("Secret", "s", guides.id, Audience::Customers, true).await;
        let mut c = create_collection(NewCollection::new("Onboarding")).await?;
        assert_eq!(c.slug, "onboarding");
        for id in [one.id, secret.id, two.id] {
            add_to_collection(c.id, id, None).await?;
        }
        let twice = add_to_collection(c.id, one.id, None).await;
        assert!(twice.is_err(), "added twice");
        reorder_collection(c.id, &[two.id, secret.id, one.id]).await?;
        let label = Label::new("Einstieg", "einstieg");
        put_collection_translation(c.id, "de", label).await?;

        let page = help_collection("onboarding", "de", Audience::Public)
            .await?
            .unwrap();
        assert_eq!(page.collection.translation.name, "Einstieg");
        assert_eq!(page.redirect_slug.as_deref(), Some("einstieg"));
        let ids: Vec<i64> = page.articles.iter().map(|r| r.model.id).collect();
        assert_eq!(ids, [two.id, one.id]);
        let page = help_collection("einstieg", "en", Audience::Customers)
            .await?
            .unwrap();
        assert_eq!(page.articles.len(), 3);

        c.is_active = false;
        save_collection(&mut c).await?;
        let page = help_collection("onboarding", "en", Audience::Public).await?;
        assert!(page.is_none());
        Ok::<(), laravel::Error>(())
    })
    .await
    .unwrap();
}
