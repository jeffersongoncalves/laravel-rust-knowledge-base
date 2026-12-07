use laravel::db::AnyTransaction;

// The final shape of the PHP package's ten migrations (kb_ prefix, no source_locale).
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("kb_categories", |table| {
            table.id();
            table
                .foreign_id("parent_id")
                .nullable()
                .references("kb_categories")
                .null_on_delete();
            table.string("name");
            table.string("slug").unique();
            table.text("description").nullable();
            table.string("icon").nullable();
            table.string("visibility").length(16).default("public");
            table.boolean("is_active").default(true).index();
            table.integer("sort_order").default(0);
            table.timestamps();
            table.soft_deletes();
        })
        .await?;

    tx.schema()
        .create("kb_category_translations", |table| {
            table.id();
            table
                .foreign_id("category_id")
                .references("kb_categories")
                .cascade_on_delete();
            table.string("locale").length(16);
            table.string("name");
            table.string("slug");
            table.text("description").nullable();
            table.timestamps();
            table.unique(["category_id", "locale"]);
            table.unique(["locale", "slug"]);
        })
        .await?;

    tx.schema()
        .create("kb_articles", |table| {
            table.id();
            table.string("uuid").length(36).unique();
            table
                .foreign_id("category_id")
                .references("kb_categories")
                .restrict_on_delete();
            table.string("title");
            table.string("slug").unique();
            table.long_text("content");
            table.text("excerpt").nullable();
            table.morphs("author");
            table.string("status").length(16).default("draft");
            table.string("visibility").length(16).default("public");
            table.string("seo_title").nullable();
            table.text("seo_description").nullable();
            table.string("seo_keywords").nullable();
            table.big_integer("view_count").default(0);
            table.big_integer("helpful_count").default(0);
            table.big_integer("not_helpful_count").default(0);
            table.timestamp("published_at").nullable();
            table.integer("current_version").default(1);
            table.integer("sort_order").default(0);
            table.json("metadata").nullable();
            table.timestamps();
            table.soft_deletes();
            table.index(["status", "visibility"]);
        })
        .await?;

    tx.schema()
        .create("kb_article_translations", |table| {
            table.id();
            table
                .foreign_id("article_id")
                .references("kb_articles")
                .cascade_on_delete();
            table.string("locale").length(16);
            table.string("title");
            table.string("slug");
            table.long_text("content");
            table.text("excerpt").nullable();
            table.string("seo_title").nullable();
            table.text("seo_description").nullable();
            table.string("seo_keywords").nullable();
            table.string("status").length(16).default("draft");
            table.timestamp("published_at").nullable();
            table.boolean("is_outdated").default(false).index();
            table.timestamp("outdated_at").nullable();
            table.timestamps();
            table.unique(["article_id", "locale"]);
            table.unique(["locale", "slug"]);
        })
        .await?;

    tx.schema()
        .create("kb_article_versions", |table| {
            table.id();
            table
                .foreign_id("article_id")
                .references("kb_articles")
                .cascade_on_delete();
            table.integer("version_number");
            table.string("locale").length(16).nullable();
            table.string("title");
            table.long_text("content");
            table.text("excerpt").nullable();
            table.morphs("editor");
            table.text("change_notes").nullable();
            table.timestamp("created_at");
            table.unique(["article_id", "version_number"]);
        })
        .await?;

    tx.schema()
        .create("kb_article_feedback", |table| {
            table.id();
            table
                .foreign_id("article_id")
                .references("kb_articles")
                .cascade_on_delete();
            table.nullable_morphs("user");
            table.boolean("is_helpful");
            table.text("comment").nullable();
            table.string("ip_address").length(45).nullable();
            table.timestamp("created_at");
        })
        .await?;

    tx.schema()
        .create("kb_article_relations", |table| {
            table.id();
            table
                .foreign_id("article_id")
                .references("kb_articles")
                .cascade_on_delete();
            table
                .foreign_id("related_article_id")
                .references("kb_articles")
                .cascade_on_delete();
            table.integer("sort_order").default(0);
            table.timestamps();
            table.unique(["article_id", "related_article_id"]);
        })
        .await?;

    tx.schema()
        .create("kb_collections", |table| {
            table.id();
            table.string("name");
            table.string("slug").unique();
            table.text("description").nullable();
            table.boolean("is_active").default(true).index();
            table.integer("sort_order").default(0);
            table.timestamps();
            table.soft_deletes();
        })
        .await?;

    tx.schema()
        .create("kb_collection_translations", |table| {
            table.id();
            table
                .foreign_id("collection_id")
                .references("kb_collections")
                .cascade_on_delete();
            table.string("locale").length(16);
            table.string("name");
            table.string("slug");
            table.text("description").nullable();
            table.timestamps();
            table.unique(["collection_id", "locale"]);
            table.unique(["locale", "slug"]);
        })
        .await?;

    tx.schema()
        .create("kb_collection_article", |table| {
            table.id();
            table
                .foreign_id("collection_id")
                .references("kb_collections")
                .cascade_on_delete();
            table
                .foreign_id("article_id")
                .references("kb_articles")
                .cascade_on_delete();
            table.integer("sort_order").default(0);
            table.timestamps();
            table.unique(["collection_id", "article_id"]);
        })
        .await?;

    tx.schema()
        .create("kb_article_assets", |table| {
            table.id();
            table.string("uuid").length(36).unique();
            table
                .foreign_id("article_id")
                .references("kb_articles")
                .cascade_on_delete();
            table.string("kind").length(16);
            table.string("locale").length(16).nullable();
            table.string("disk");
            table.string("path");
            table.string("original_name");
            table.string("mime_type");
            table.big_integer("size");
            table.integer("width").nullable();
            table.integer("height").nullable();
            table.timestamps();
            table.index(["article_id", "locale"]);
        })
        .await?;

    Ok(())
}
