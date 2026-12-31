// The tests are a program that uses the library, because the models need the code that KSP makes.

plugins {
    kotlin("jvm")
    id("com.google.devtools.ksp")
}

dependencies {
    testImplementation(project(":nmdb"))
    kspTest(project(":nmdb-ksp"))
    testImplementation(kotlin("test-junit"))
}

val repository = rootProject.layout.projectDirectory.dir("..")
val target = repository.dir(System.getenv("CARGO_TARGET_DIR") ?: "target")

val library by tasks.registering(Exec::class) {
    description = "Builds the library in Rust."
    workingDir(repository)
    commandLine("cargo", "build", "--release", "-p", "nmdb-jni")
}

tasks.test {
    dependsOn(library)
    systemProperty("nmdb.library", target.file("release/" + System.mapLibraryName("nmdb_jni")).asFile.path)
    // The library in Rust is not one of the sources that Gradle sees.
    outputs.upToDateWhen { false }
    testLogging {
        events("passed", "skipped", "failed")
        exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
    }
}

val testJar by tasks.registering(Jar::class) {
    archiveClassifier = "tests"
    from(sourceSets.test.get().output)
}

// All that the tests need, for `.github/run-on-android.sh kotlin`.
tasks.register<Sync>("forAndroid") {
    from(testJar, configurations.testRuntimeClasspath)
    into(layout.buildDirectory.dir("forAndroid"))
}
