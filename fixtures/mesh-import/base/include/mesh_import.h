#pragma once

#include <string>
#include <vector>

struct Mesh {
    std::string name;
    double scale = 1.0;
};

class Scene {
public:
    bool importMeshes(const std::vector<Mesh>& meshes);
    std::size_t size() const { return meshes_.size(); }

private:
    std::vector<Mesh> meshes_;
};
