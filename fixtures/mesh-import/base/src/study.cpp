#include "mesh_import.h"

#include <iostream>

int runStudy(Scene& scene, const std::vector<Mesh>& meshes)
{
    if (!scene.importMeshes(meshes)) {
        std::cerr << "Import failed\n";
        return 1;
    }
    return 0;
}
