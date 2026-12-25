-- 普通文件按用户和路径去重，成品跨用户互斥，任务详情仍按用户隔离。
ALTER TABLE traffic_imports ADD COLUMN source_instance_id TEXT;
ALTER TABLE traffic_imports ADD COLUMN artifact_id TEXT;
DROP INDEX traffic_import_active;
CREATE UNIQUE INDEX traffic_import_active ON traffic_imports(actor_id, path)
    WHERE finished_at IS NULL AND artifact_id IS NULL;
CREATE UNIQUE INDEX capture_import_active ON traffic_imports(source_instance_id, artifact_id, target_instance_id)
    WHERE finished_at IS NULL AND artifact_id IS NOT NULL;
