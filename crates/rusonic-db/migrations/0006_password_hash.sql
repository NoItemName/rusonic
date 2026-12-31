-- Renombra password_hex -> password_hash.
-- El reference guardaba la contraseña en hex reversible (para salt-tokens
-- t = md5(password + salt)); se abandona ese flujo a favor de un hash bcrypt
-- no reversible (la contraseña en claro nunca se almacena).
ALTER TABLE users RENAME COLUMN password_hex TO password_hash;
