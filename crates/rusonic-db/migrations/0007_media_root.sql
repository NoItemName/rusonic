-- Guarda la carpeta de música (raíz) a la que pertenece cada archivo, para
-- filtrar por musicFolderId y calcular rutas relativas. Las filas anteriores
-- quedan con root = '' hasta el siguiente escaneo (que las reescribe).
ALTER TABLE media_file ADD COLUMN root TEXT NOT NULL DEFAULT '';
CREATE INDEX idx_media_file_root ON media_file(root);
