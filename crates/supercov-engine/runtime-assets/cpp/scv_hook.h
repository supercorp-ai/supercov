/* At the end of every test file of the copy: tells the runtime when each test
   begins and ends, in the way of the framework the file includes. A program
   may be made of many such files, and the first of them reports. */
#ifndef __SCV_HOOK_H
#define __SCV_HOOK_H
#include "scv_rt.h"

#ifdef __cplusplus
#if __cplusplus >= 201103L || (defined(_MSVC_LANG) && _MSVC_LANG >= 201103L)
#if defined(GTEST_TEST) || defined(DOCTEST_VERSION) || defined(CATCH_VERSION_MAJOR) || defined(CATCH_TEST_MACROS_HPP_INCLUDED)
namespace {
/* What older versions of a framework do not say. */
template <class T> auto __scv_file(const T &test, int) -> decltype(test.file()) { return test.file(); }
template <class T> const char *__scv_file(const T &, long) { return ""; }
template <class T> auto __scv_was_skipped(const T &result, int) -> decltype(result.Skipped()) { return result.Skipped(); }
template <class T> bool __scv_was_skipped(const T &, long) { return false; }
template <class T> auto __scv_went_well(const T &stats, int) -> decltype(stats.testCaseSuccess) { return stats.testCaseSuccess; }
template <class T> bool __scv_went_well(const T &stats, long) { return !stats.failure_flags; }
}
#endif

#if defined(GTEST_TEST)
namespace {
struct ScvGoogleTest : ::testing::EmptyTestEventListener {
    const char *suite = "";
    void before(const char *next) {
        __scv_outside(suite);
        suite = next;
    }
#ifdef INSTANTIATE_TEST_SUITE_P
    void OnTestSuiteStart(const ::testing::TestSuite &s) override { before(s.name()); }
    void OnTestSuiteEnd(const ::testing::TestSuite &) override { before(""); }
#else
    void OnTestCaseStart(const ::testing::TestCase &s) override { before(s.name()); }
    void OnTestCaseEnd(const ::testing::TestCase &) override { before(""); }
#endif
    void OnTestStart(const ::testing::TestInfo &t) override {
        __scv_outside(suite);
        ::std::string name = suite;
        name += '.';
        name += t.name();
        __scv_begins(__scv_file(t, 0), name.c_str());
    }
    void OnTestEnd(const ::testing::TestInfo &t) override {
        const ::testing::TestResult &result = *t.result();
        __scv_ends(result.Failed() ? 'f' : __scv_was_skipped(result, 0) ? 's' : 'p');
    }
};
const int __scv_google_test = __scv_reports(1) ? (::testing::UnitTest::GetInstance()->listeners().Append(new ScvGoogleTest), 1) : 0;
}

#elif defined(CATCH_TEST_MACROS_HPP_INCLUDED) || defined(CATCH_AMALGAMATED_HPP_INCLUDED)
#ifndef CATCH_AMALGAMATED_HPP_INCLUDED
#include <catch2/reporters/catch_reporter_event_listener.hpp>
#include <catch2/reporters/catch_reporter_registrars.hpp>
#include <catch2/catch_test_case_info.hpp>
#endif
namespace {
struct ScvCatch : Catch::EventListenerBase {
    using Catch::EventListenerBase::EventListenerBase;
    const bool first = __scv_reports(2);
    void testCaseStarting(Catch::TestCaseInfo const &t) override {
        if (!first) return;
        __scv_outside("");
        __scv_begins(t.lineInfo.file, t.name.c_str());
    }
    void testCaseEnded(Catch::TestCaseStats const &s) override {
        if (!first) return;
        const auto &all = s.totals.testCases;
        __scv_ends(all.failed ? 'f' : all.total() && !all.passed && !all.failedButOk ? 's' : 'p');
    }
};
CATCH_REGISTER_LISTENER(ScvCatch)
}

#elif defined(CATCH_VERSION_MAJOR) && (defined(CATCH_CONFIG_MAIN) || defined(CATCH_CONFIG_RUNNER))
/* Version 2 has its listeners only in the file that holds the runner. */
namespace {
struct ScvCatch : Catch::TestEventListenerBase {
    using Catch::TestEventListenerBase::TestEventListenerBase;
    const bool first = __scv_reports(2);
    void testCaseStarting(Catch::TestCaseInfo const &t) override {
        if (!first) return;
        __scv_outside("");
        __scv_begins(t.lineInfo.file, t.name.c_str());
    }
    bool assertionEnded(Catch::AssertionStats const &) override { return true; }
    void testCaseEnded(Catch::TestCaseStats const &s) override {
        if (first) __scv_ends(s.totals.testCases.failed ? 'f' : 'p');
    }
};
CATCH_REGISTER_LISTENER(ScvCatch)
}

#elif defined(DOCTEST_VERSION)
namespace {
struct ScvDoctest : doctest::IReporter {
    static const char *text(const char *value) { return value ? value : ""; }
    static const char *text(const doctest::String &value) { return value.c_str(); }
    explicit ScvDoctest(const doctest::ContextOptions &) {}
    void report_query(const doctest::QueryData &) override {}
    void test_run_start() override {}
    void test_run_end(const doctest::TestRunStats &) override {}
    void test_case_start(const doctest::TestCaseData &t) override {
        __scv_outside("");
        __scv_begins(text(t.m_file), text(t.m_name));
    }
    /* Again for its next subcase. */
    void test_case_reenter(const doctest::TestCaseData &) override {}
    void test_case_end(const doctest::CurrentTestCaseStats &s) override {
        __scv_ends(__scv_went_well(s, 0) ? 'p' : 'f');
    }
    void test_case_exception(const doctest::TestCaseException &) override {}
    void subcase_start(const doctest::SubcaseSignature &) override {}
    void subcase_end() override {}
    void log_assert(const doctest::AssertData &) override {}
    void log_message(const doctest::MessageData &) override {}
    void test_case_skipped(const doctest::TestCaseData &) override {}
};
const int __scv_doctest = __scv_reports(3) ? (doctest::registerReporter<ScvDoctest>("supercov", 1, false), 1) : 0;
}

#elif defined(BOOST_AUTO_TEST_SUITE)
#include <boost/version.hpp>
#if BOOST_VERSION >= 105900
#include <boost/test/framework.hpp>
#include <boost/test/results_collector.hpp>
#include <boost/test/tree/observer.hpp>
#include <boost/test/tree/test_unit.hpp>
#include <string>
namespace {
struct ScvBoost : boost::unit_test::test_observer {
    static void begins(boost::unit_test::test_unit const &t) {
        const boost::unit_test::const_string file = t.p_file_name;
        const ::std::string path(file.begin(), file.end()), name = t.full_name();
        __scv_outside("");
        __scv_begins(path.c_str(), name.c_str());
    }
    void test_unit_start(boost::unit_test::test_unit const &t) override {
        if (t.p_type == boost::unit_test::TUT_CASE) begins(t);
    }
    void test_unit_finish(boost::unit_test::test_unit const &t, unsigned long) override {
        if (t.p_type != boost::unit_test::TUT_CASE) return;
        __scv_ends(boost::unit_test::results_collector.results(t.p_id).passed() ? 'p' : 'f');
    }
    /* What the test asks for before it runs is not there. */
    void test_unit_skipped(boost::unit_test::test_unit const &t, boost::unit_test::const_string) override {
        if (t.p_type != boost::unit_test::TUT_CASE) return;
        begins(t);
        __scv_ends('s');
    }
};
ScvBoost __scv_boost_observer;
const int __scv_boost = __scv_reports(5) ? (boost::unit_test::framework::register_observer(__scv_boost_observer), 1) : 0;
}
#endif

#elif defined(TEST_GROUP_BASE)
#include "CppUTest/TestPlugin.h"
#include "CppUTest/TestRegistry.h"
#include "CppUTest/TestResult.h"
namespace {
/* Nothing here allocates while a test runs: it would be the test's leak. */
struct ScvCppUTest : TestPlugin {
    size_t failures;
    ScvCppUTest() : TestPlugin("supercov"), failures(0) {}
    void preTestAction(UtestShell &t, TestResult &result) override {
        char name[2048];
        size_t at = 0;
        {
            const SimpleString group = t.getGroup(), test = t.getName();
            for (const char *from = group.asCharString(); *from && at < 1024;) name[at++] = *from++;
            name[at++] = '.';
            for (const char *from = test.asCharString(); *from && at < sizeof name - 1;) name[at++] = *from++;
            name[at] = 0;
        }
        const SimpleString file = t.getFile();
        failures = result.getFailureCount();
        __scv_outside("");
        __scv_begins(file.asCharString(), name);
    }
    void postTestAction(UtestShell &, TestResult &result) override {
        __scv_ends(result.getFailureCount() != failures ? 'f' : 'p');
    }
};
/* The plugin that came last hears last how a test went, after those that look
   for leaks and for calls that were never made. A program adds its own before
   it runs its tests, so this one comes as they run, from the registry. */
struct ScvRegistry : TestRegistry {
    ScvCppUTest plugin;
    bool added;
    ScvRegistry() : added(false) {}
    void runAllTests(TestResult &result) override {
        if (!added) installPlugin(&plugin);
        added = true;
        TestRegistry::runAllTests(result);
    }
};
/* A registry takes a test in front of those it has: twice is in order. */
void __scv_moves(TestRegistry &from, TestRegistry &to) {
    for (UtestShell *test = from.getFirstTest(), *next; test; test = next) {
        next = test->getNext();
        to.addTest(test);
    }
}
int __scv_listens() {
    static ScvRegistry registry;
    TestRegistry &before = *TestRegistry::getCurrentRegistry(), turned;
    __scv_moves(before, turned);
    __scv_moves(turned, registry);
    registry.setCurrentRegistry(&registry);
    return 1;
}
const int __scv_cpputest = __scv_reports(6) && __scv_listens();
}
#endif
#endif

#elif defined(__SCV_UNITY) && defined(UNITY_INTERNALS_H)
/* The file began by calling Unity's runner by the name of this one. */
#undef UnityDefaultTestRun
extern void UnityDefaultTestRun(UnityTestFunction, const char *, const int);
#if defined(_WIN32) && defined(__GNUC__) && !defined(__clang__)
/* `unity.h` declared it already, and not as this file's own. */
__attribute__((weak))
#else
__SCV_SHARED
#endif
void __scv_unity(UnityTestFunction test, const char *name, const int line) {
    const UNITY_COUNTER_TYPE failures = Unity.TestFailures, ignores = Unity.TestIgnores;
#ifdef __SCV_MUTANTS
    if (!__scv_chosen(name)) return;
#endif
    __scv_reports(4);
    __scv_outside("");
    __scv_begins(Unity.TestFile, name);
    UnityDefaultTestRun(test, name, line);
    __scv_ends(Unity.TestFailures != failures ? 'f' : Unity.TestIgnores != ignores ? 's' : 'p');
}
#endif
#endif
