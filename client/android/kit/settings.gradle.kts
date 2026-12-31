// The app's logic that needs no Android, as its own build: `./gradlew -p kit test` runs on any computer with a JDK,
// without the Android SDK. The app build includes it (../settings.gradle.kts).
pluginManagement {
    repositories {
        gradlePluginPortal()
        mavenCentral()
    }
}

dependencyResolutionManagement {
    repositories {
        mavenCentral()
    }
    versionCatalogs {
        create("libs") {
            from(files("../gradle/libs.versions.toml"))
        }
    }
}

rootProject.name = "kit"
