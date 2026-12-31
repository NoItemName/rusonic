//! getMusicDirectory: subcarpetas y pistas directas de un directorio.

use std::collections::BTreeMap;

use axum::extract::{RawQuery, State};
use axum::response::Response;
use axum::Extension;

use rusonic_core::{CoreError, MediaFile, User};
use rusonic_db::Db;

use crate::auth::api_error;
use crate::document::{ok, Node};
use crate::stars::UserStars;
use crate::SubsonicState;

use super::ids::{dir_id, dir_name, dir_prefix, folder_id, param, params, parent_rel, resolve_dir};
use super::internal;
use super::nodes::{song_node, song_plays};

/// Pistas que hay bajo el directorio `id`, a cualquier profundidad. None si no
/// es un id de directorio.
pub(crate) async fn songs_in_dir(
    state: &SubsonicState,
    user: &User,
    id: &str,
) -> Result<Option<Result<Vec<MediaFile>, CoreError>>, CoreError> {
    let Some((root, rel)) = resolve_dir(state, user, id).await? else {
        return Ok(None);
    };
    let prefix = dir_prefix(&root, &rel);
    Ok(Some(state.db.songs_under(&root, &prefix).await))
}

/// Contenido de un directorio: subcarpetas (con sus pistas recursivas) y
/// pistas directas. None si la ruta relativa no existe (no hay pistas bajo
/// ella).
struct Listing {
    subdirs: BTreeMap<String, u64>,
    songs: Vec<MediaFile>,
}

async fn list_dir(db: &Db, root: &str, rel: &str) -> Result<Option<Listing>, CoreError> {
    let prefix = dir_prefix(root, rel);
    let files = db.songs_under(root, &prefix).await?;
    if files.is_empty() && !rel.is_empty() {
        return Ok(None);
    }
    let mut listing = Listing {
        subdirs: BTreeMap::new(),
        songs: Vec::new(),
    };
    for f in files {
        let Some(rest) = f.path.strip_prefix(&prefix) else {
            continue;
        };
        let sub = rest.split_once('/').map(|(dir, _)| dir.to_string());
        match sub {
            Some(dir) => *listing.subdirs.entry(dir).or_insert(0) += 1,
            None => listing.songs.push(f),
        }
    }
    Ok(Some(listing))
}

/// `GET /rest/getMusicDirectory?id=<id de directorio>`: subcarpetas (isDir)
/// y pistas directas de un directorio.
pub async fn get_music_directory(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    let params = params(query.as_deref());
    let Some(id) = param(&params, "id") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let resolved = match resolve_dir(&state, &user, id).await {
        Ok(r) => r,
        Err(e) => return internal(e),
    };
    let Some((root, rel)) = resolved else {
        return api_error(70, "Directory not found", None);
    };
    let listing = match list_dir(&state.db, &root, &rel).await {
        Err(e) => return internal(e),
        Ok(None) => return api_error(70, "Directory not found", None),
        Ok(Some(l)) => l,
    };
    let folder = folder_id(&root);
    let dir = dir_id(&folder, &rel);
    let subdirs = listing.subdirs.keys().map(|sub| {
        let child_rel = if rel.is_empty() {
            sub.clone()
        } else {
            format!("{rel}/{sub}")
        };
        Node::new()
            .attr("id", dir_id(&folder, &child_rel))
            .attr("parent", &dir)
            .attr("title", sub)
            .attr("isDir", true)
            .attr("musicFolderId", &folder)
    });
    let plays = match song_plays(&state.db, &listing.songs).await {
        Ok(p) => p,
        Err(e) => return internal(e),
    };
    let songs = listing.songs.iter().map(|s| song_node(s, &stars, &plays));
    let children: Vec<Node> = subdirs.chain(songs).collect();
    let parent = (!rel.is_empty()).then(|| dir_id(&folder, parent_rel(&rel)));
    let directory = Node::new()
        .attr("id", &dir)
        .attr("name", dir_name(&root, &rel))
        .attr_opt("parent", parent)
        .list("child", children);
    ok("directory", directory)
}
