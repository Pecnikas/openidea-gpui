#include "shapes/shapes.h"

#include <cstdlib>
#include <gtest/gtest.h>

TEST(Polygon, SquarePerimeter) {
    shapes::Polygon square;
    square.add({0, 0});
    square.add({0, 1});
    square.add({1, 1});
    square.add({1, 0});
    EXPECT_DOUBLE_EQ(square.perimeter(), 4);
}

TEST(Polygon, EmptyHasNoPerimeter) { EXPECT_EQ(shapes::Polygon().perimeter(), 0); }

// The opt-in failing test: OPENIDEA_FAIL=1 ctest.
TEST(Polygon, FailsOnRequest) {
    // FIXME: drop once the run tests cover failures elsewhere.
    EXPECT_EQ(std::getenv("OPENIDEA_FAIL"), nullptr);
}
