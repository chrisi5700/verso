#include "mesh_import.h"

bool Scene::importMeshes(const std::vector<Mesh>& meshes)
{
    for (const Mesh& mesh : meshes) {
        if (mesh.name.empty()) {
            return false;
        }
        meshes_.push_back(mesh);
    }
    return true;
}
