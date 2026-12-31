//! getIndexes / getArtists: artistas agrupados por inicial.

use std::collections::BTreeMap;

use axum::extract::{RawQuery, State};
use axum::response::Response;
use axum::Extension;

use rusonic_core::{CoreError, User};
use rusonic_db::Stars;

use crate::document::{ok, Node};
use crate::stars::UserStars;
use crate::SubsonicState;

use super::articles::{ignored_articles, initial, pick_artist_dir, sort_name};
use super::ids::{params, rel_path};
use super::{folder_filter, folder_scope, internal};

/// Artistas (nombre, id de directorio) ordenados por nombre, dentro de la
/// carpeta pedida.
async fn artist_dirs(
    state: &SubsonicState,
    scope: Option<&str>,
    articles: &[String],
) -> Result<Vec<(String, String)>, CoreError> {
    let rows = state.db.artist_track_paths(scope).await?;
    // artista -> raíz -> rutas relativas de sus pistas.
    let mut by_artist: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for (artist, r, path) in rows {
        if let Some(rel) = rel_path(&r, &path) {
            by_artist
                .entry(artist)
                .or_default()
                .entry(r)
                .or_default()
                .push(rel.to_string());
        }
    }
    let mut artists: Vec<(String, String)> = by_artist
        .into_iter()
        .filter_map(|(artist, roots)| pick_artist_dir(&roots).map(|dir| (artist, dir)))
        .collect();
    // El chunk_by de index_response exige que la misma inicial sea contigua:
    // el BTreeMap ordena por nombre crudo (case-sensitive), así que sin este
    // orden "A Day..." y "a-ha" terminarían en dos tramos distintos. El
    // artículo inicial se ignora al ordenar, igual que el viejo airsonic.
    artists.sort_by(|(x, _), (y, _)| {
        let (sx, sy) = (sort_name(x, articles), sort_name(y, articles));
        initial(x, articles)
            .cmp(&initial(y, articles))
            .then_with(|| sx.to_lowercase().cmp(&sy.to_lowercase()))
            .then_with(|| x.cmp(y))
    });
    Ok(artists)
}

/// Entrada de un índice: nombre e id del artista y, si se conoce, cuántos
/// álbumes tiene.
struct IndexEntry {
    name: String,
    id: String,
    albums: Option<u64>,
}

/// Cuerpo común de getIndexes / getArtists: artistas (ya ordenados) agrupados
/// por inicial.
fn index_response(
    tag: &'static str,
    artists: Result<Vec<IndexEntry>, CoreError>,
    stars: &Stars,
    articles: &[String],
) -> Response {
    let artists = match artists {
        Ok(a) => a,
        Err(e) => return internal(e),
    };
    let letters = artists.chunk_by(|a, b| initial(&a.name, articles) == initial(&b.name, articles));
    let index = letters.map(|same| {
        let entries = same.iter().map(|artist| {
            Node::new()
                .attr("id", &artist.id)
                .attr("name", &artist.name)
                .attr_opt("albumCount", artist.albums)
                .attr_opt("starred", stars.artist(&artist.name))
        });
        let letter = initial(&same[0].name, articles).to_string();
        Node::new().attr("name", letter).list("artist", entries)
    });
    // El atributo informa qué artículos se ignoraron, igual que el viejo.
    let ignored = articles.join(" ");
    ok(
        tag,
        Node::new()
            .attr("ignoredArticles", ignored)
            .list("index", index),
    )
}

/// `GET /rest/getIndexes?musicFolderId=`: artistas agrupados por inicial.
/// El id de cada artista es el id de directorio de su carpeta.
pub async fn get_indexes(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    let folder = match folder_filter(&state, &user, &params(query.as_deref())).await {
        Ok(f) => f,
        Err(e) => return internal(e),
    };
    let scope = match folder_scope(&state, &user, &folder).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let articles = ignored_articles(&state).await;
    let artists = artist_dirs(&state, scope.as_deref(), &articles)
        .await
        .map(|artists| {
            let entry = |(name, id)| IndexEntry {
                name,
                id,
                albums: None,
            };
            artists.into_iter().map(entry).collect()
        });
    index_response("indexes", artists, &stars, &articles)
}

/// `GET /rest/getArtists?musicFolderId=`: artistas agrupados por inicial. El
/// id de cada artista es su nombre, que es lo que agrupa álbumes en getArtist.
pub async fn get_artists(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    let folder = match folder_filter(&state, &user, &params(query.as_deref())).await {
        Ok(f) => f,
        Err(e) => return internal(e),
    };
    let scope = match folder_scope(&state, &user, &folder).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let articles = ignored_articles(&state).await;
    let artists = state.db.artist_album_counts(scope.as_deref()).await;
    let artists = artists.map(|artists| {
        let entry = |(name, albums): (String, u64)| IndexEntry {
            id: name.clone(),
            name,
            albums: Some(albums),
        };
        artists.into_iter().map(entry).collect()
    });
    index_response("artists", artists, &stars, &articles)
}
