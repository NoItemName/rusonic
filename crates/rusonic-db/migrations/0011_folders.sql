-- Carpetas de música administrables: cada carpeta se identifica por el
-- hash FNV-1a 64-bit (hex16) de su ruta canónica, igual que el musicFolderId
-- que sirve el API Subsonic. name es el nombre legible mostrado en el panel.
CREATE TABLE folders (
    id     TEXT    NOT NULL,
    name   TEXT    NOT NULL,
    path   TEXT    NOT NULL UNIQUE,
    PRIMARY KEY (id)
);

-- Asignación de carpetas a usuarios: semántica default-closed, un usuario
-- solo puede acceder a las carpetas que le fueron asignadas; sin
-- asignaciones no ve música (las consultas musicales vuelven vacías). El
-- rol admin no se filtra. Como en user_star, la fila queda aunque la
-- carpeta se elimine, y vuelve a valer si reaparece.
CREATE TABLE user_folder_assignments (
    username     TEXT    NOT NULL,
    folder_id    TEXT    NOT NULL,
    assigned_at  INTEGER NOT NULL,
    PRIMARY KEY (username, folder_id)
);
