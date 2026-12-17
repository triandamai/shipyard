-- Allow deleting a registry_namespaces row (including via ON DELETE CASCADE from
-- projects/organizations) to cleanly remove dependent service_artifact_sources
-- bindings instead of failing with a foreign key violation on cascade ordering.
ALTER TABLE service_artifact_sources
    DROP CONSTRAINT IF EXISTS service_artifact_sources_namespace_id_fkey,
    ADD CONSTRAINT service_artifact_sources_namespace_id_fkey
        FOREIGN KEY (namespace_id) REFERENCES registry_namespaces(id) ON DELETE CASCADE;
