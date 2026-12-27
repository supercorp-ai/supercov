#include "number.h"
#include "words.hpp"
#include <cstdlib>
#if __has_include(<catch2/catch_test_macros.hpp>)
#include <catch2/catch_test_macros.hpp>
#else
#define CATCH_CONFIG_MAIN
#include <catch2/catch.hpp>
#endif

#define SCENARIO_TEST(name) TEST_CASE(#name, "[numbers]")
#define SAME(one, other) REQUIRE((one) == (other))

#if defined(SUITE)
#include "scenarios.inc"

// One test, however often its sections have it run.
TEST_CASE("sections of one")
{
    SECTION("zero") { REQUIRE(sign_of(0) == 0); }
    SECTION("empty") { REQUIRE(length_of("") == -1); }
}
#elif defined(FAILING)
TEST_CASE("passes") { REQUIRE(sign_of(3) == 1); }
TEST_CASE("fails") { REQUIRE(sign_of(-3) == 1); }
#ifdef SKIP
TEST_CASE("skipped") { SKIP(); }
#endif
#else
TEST_CASE("passes") { REQUIRE(sign_of(3) == 1); }
TEST_CASE("aborts")
{
    sign_of(-3);
    std::_Exit(3);
}
TEST_CASE("never") { REQUIRE(sign_of(0) == 0); }
#endif
