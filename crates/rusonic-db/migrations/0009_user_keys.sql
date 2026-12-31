-- "Ana" y "ana" no pueden ser dos usuarios: se confundirían en la lista de
-- usuarios y como dueños de playlists públicas.
CREATE UNIQUE INDEX idx_users_username_nocase ON users(username COLLATE NOCASE);

-- La clave para apps identifica al usuario por sí sola (parámetro apiKey).
-- Es aleatoria y se guarda recuperable porque el protocolo exige calcular
-- md5(clave + salt). Nunca es la contraseña, que solo existe como bcrypt.
CREATE UNIQUE INDEX idx_users_api_key ON users(api_key);
