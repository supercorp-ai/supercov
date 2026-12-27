import groovy.json.JsonSlurper
import org.gradle.plugin.compatibility.compatibility

plugins {
    id("com.gradle.plugin-publish") version "2.2.1"
}

group = "com.supercov"
// Supercov's own version, which every package of it carries.
version = (JsonSlurper().parse(file("../../../package.json")) as Map<*, *>)["version"] as String

repositories { mavenCentral() }

dependencies {
    testImplementation("org.junit.jupiter:junit-jupiter:5.14.5")
    testRuntimeOnly("org.junit.platform:junit-platform-launcher")
}

sourceSets {
    main { java.srcDir("../core/src/main/java") }
    test {
        java.srcDir("../core/src/test/java")
        resources.srcDir("../core/src/test/resources")
    }
}

// Gradle 7 and 8 run on Java 8 too.
tasks.compileJava { options.release = 8 }
tasks.withType<JavaCompile>().configureEach { options.compilerArgs.addAll(listOf("-Xlint:all,-options,-processing", "-Werror")) }

// The version and the SHA-256 of each platform's archive of the release this
// plugin belongs to, which scripts/jvm-release.mjs writes.
tasks.processResources {
    from("../build/release.properties") { into("com/supercov/core") }
    doFirst { require(file("../build/release.properties").isFile) { "Run `node scripts/jvm-release.mjs` first: it writes the digests of the release this plugin downloads." } }
}

// The licence is in every package of Supercov's, and named in its description.
tasks.jar { metaInf { from("../../../LICENSE") } }
publishing.publications.withType<MavenPublication>().configureEach {
    pom.licenses {
        license {
            name = "MIT"
            url = "https://opensource.org/license/mit"
        }
    }
}

tasks.javadoc { (options as StandardJavadocDocletOptions).addBooleanOption("Xdoclint:all,-missing", true) }

// Where the tests' builds find the plugin: the builds that Supercov starts in
// them know nothing of the classpath TestKit would give theirs.
publishing.repositories.maven {
    name = "test"
    url = uri(layout.buildDirectory.dir("repository"))
}

tasks.test {
    dependsOn("publishAllPublicationsToTestRepository")
    useJUnitPlatform()
    systemProperty("supercov.test.version", version)
    systemProperty("supercov.test.repository", layout.buildDirectory.dir("repository").get().asFile.toURI())
    // Where they download Supercov from: with -Preleased, from this version's
    // release, as every other build does.
    systemProperty("supercov.test.release", if (providers.gradleProperty("released").isPresent) "" else file("../build/release").toURI())
    testLogging {
        events("passed", "failed", "skipped")
        exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
    }
}

gradlePlugin {
    website = "https://supercov.com"
    vcsUrl = "https://github.com/supercorp-ai/supercov"
    plugins {
        create("supercov") {
            id = "com.supercov"
            implementationClass = "com.supercov.gradle.SupercovPlugin"
            displayName = "Supercov"
            description = "Measures the coverage of a Java or Kotlin build's own tests, test by test, and says which changed lines no test runs and which small code changes no test notices."
            tags = listOf("coverage", "code-coverage", "mutation-testing", "testing", "java", "kotlin")
            compatibility { features { configurationCache = true } }
        }
    }
}
