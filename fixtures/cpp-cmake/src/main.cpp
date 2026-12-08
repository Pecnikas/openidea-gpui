#include "shapes/shapes.h"

#include <iostream>

int main() {
    const shapes::Point corners[] = {{0, 0}, {0, 2}, {2, 2}, {2, 0}};
    shapes::Polygon square;
    // Intentional warning (clang-tidy modernize-loop-convert): a range-based for loop.
    for (int i = 0; i < 4; i++) {
        square.add(corners[i]);
    }
    // TODO: read the points from the command line.
    double length = square.perimeter();
    // Set a breakpoint here (QA: debugger) and inspect `square`.
    std::cout << "perimeter " << length << "\n";
    return 0;
}
