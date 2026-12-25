#include "mesh_import.h"

#include <cassert>

int main()
{
    Scene scene;
    assert(scene.importMeshes({{"wheel"}, {"axle"}}));
    assert(scene.size() == 2);
    assert(!scene.importMeshes({{""}}));
}
