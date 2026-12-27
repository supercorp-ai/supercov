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
