-- Scrobbling: contador global de reproducciones y fecha de la última
-- (epoch en milisegundos, misma unidad que el parámetro `time` del
-- cliente). El upsert del scanner no los toca: solo los sube el scrobble.

ALTER TABLE media_file ADD COLUMN play_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE media_file ADD COLUMN play_date  INTEGER;