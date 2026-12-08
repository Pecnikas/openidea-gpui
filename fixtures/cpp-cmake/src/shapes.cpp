#include "shapes/shapes.h"

#include <cmath>

namespace shapes {

double distance(Point a, Point b) { return std::hypot(a.x - b.x, a.y - b.y); }

void Polygon::add(Point point) { points_.push_back(point); }

std::size_t Polygon::size() const { return points_.size(); }

double Polygon::perimeter() const {
    if (points_.empty()) {
        return 0;
    }
    double total = 0;
    for (std::size_t i = 0; i < points_.size(); i++) {
        total += distance(points_[i], points_[(i + 1) % points_.size()]);
    }
    return total;
}

} // namespace shapes
