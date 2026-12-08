cmake_minimum_required(VERSION 3.16)
project(shapes LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

add_library(geometry src/shapes.cpp)
target_include_directories(geometry PUBLIC include)

add_executable(app src/main.cpp)
target_link_libraries(app PRIVATE geometry)

enable_testing()
# GoogleTest from the system (apt install libgtest-dev, brew install googletest).
find_package(GTest)
if(GTest_FOUND)
  add_executable(shapes_test tests/shapes_test.cpp)
  target_link_libraries(shapes_test PRIVATE geometry GTest::gtest_main)
  include(GoogleTest)
  gtest_discover_tests(shapes_test)
endif()
