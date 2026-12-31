-- Usuarios: autenticación Subsonic (md5 salt / apiKey) y sesiones web.
-- password_hex: hex minúsculas del UTF-8 (encoder `hex` del reference),
-- para poder verificar también salt-tokens t = md5(password + salt).

CREATE TABLE users (
    id           INTEGER PRIMARY KEY,
    username     TEXT    NOT NULL UNIQUE,
    password_hex TEXT    NOT NULL,
    api_key      TEXT,
    admin        INTEGER NOT NULL DEFAULT 0
);