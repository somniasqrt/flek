//! Offline reads shared by CLI and app, built exclusively from SQLite.

mod composer;
pub use composer::*;
mod users;
pub use users::*;
mod history;
pub use history::*;
mod unread;
pub use unread::*;
mod mentions;
pub use mentions::*;
mod files;
pub use files::*;
mod channel;
pub use channel::*;
pub(crate) use mentions::mention_source;

/// Known workspace ids, including teams whose session cannot currently start.
pub fn team_ids(conn: &rusqlite::Connection) -> crate::Result<Vec<String>> {
    let mut statement = conn.prepare("SELECT id FROM teams ORDER BY id")?;
    let ids = statement
        .query_map([], |row| row.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    Ok(ids)
}

pub fn default_team(conn: &rusqlite::Connection, requested: Option<&str>) -> crate::Result<String> {
    if let Some(team) = requested {
        return Ok(team.to_owned());
    }
    let mut stmt = conn.prepare(
        "
            SELECT id
            FROM teams
            WHERE self_user_id IS NOT NULL AND self_user_id != ''
            ORDER BY id
        ",
    )?;
    let teams = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    match teams.as_slice() {
        [team] => Ok(team.clone()),
        [] => Err(crate::Error::NotFound(
            "no stored team; run `flek auth import` and `flek sync`".into(),
        )),
        _ => Err(crate::Error::TeamSelection(
            "several teams stored; pass --team".into(),
        )),
    }
}

mod materials;
pub use materials::*;
