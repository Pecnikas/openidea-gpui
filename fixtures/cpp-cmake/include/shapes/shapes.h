#pragma once

#include <cstddef>
#include <vector>

namespace shapes {

struct Point {
    double x = 0;
    double y = 0;
};

double distance(Point a, Point b);

/// A closed polygon, its points in order.
class Polygon {
public:
    void add(Point point);
    std::size_t size() const;
    double perimeter() const;

private:
    std::vector<Point> points_;
};

} // namespace shapes
