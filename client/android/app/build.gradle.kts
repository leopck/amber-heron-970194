plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

// The Rust core for Android (libagenthub_core.so per ABI, and its UniFFI Kotlin bindings), built by the workflow's
// `core` job with cargo-ndk and put here; see .github/workflows/android.yml.
val coreOut = rootProject.layout.projectDirectory.dir("core-out")
val coreKotlin = coreOut.dir("kotlin")
val coreJniLibs = coreOut.dir("jniLibs")
check(coreKotlin.asFile.isDirectory && coreJniLibs.asFile.isDirectory) {
    "The Rust core is missing: put the `core-android` artifact of the Android workflow into ${coreOut.asFile}"
}

/** A signing key given by the environment (the workflow makes a throwaway one per run), or none. */
fun envSigning(): Triple<String, String, String>? {
    val store = System.getenv("AGENTHUB_SIGNING_STORE") ?: return null
    return Triple(store, System.getenv("AGENTHUB_SIGNING_ALIAS").orEmpty(), System.getenv("AGENTHUB_SIGNING_PASSWORD").orEmpty())
}

android {
    namespace = "com.agenthub.android"
    compileSdk = 37

    defaultConfig {
        applicationId = "com.agenthub.android"
        // Android 8.0: AndroidX itself needs 24; 26 brings adaptive icons, notification channels and foreground services as used here.
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    signingConfigs {
        envSigning()?.let { (store, alias, password) ->
            create("environment") {
                storeFile = file(store)
                storePassword = password
                keyAlias = alias
                keyPassword = password
            }
        }
    }

    buildTypes {
        val signing = signingConfigs.findByName("environment") ?: signingConfigs.getByName("debug")
        debug {
            signingConfig = signing
        }
        release {
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
        // Like release (optimised, not debuggable) but profileable and signed like debug, for the scroll benchmark.
        create("benchmark") {
            initWith(getByName("release"))
            signingConfig = signing
            matchingFallbacks += "release"
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
        buildConfig = false
    }

    lint {
        abortOnError = true
        checkReleaseBuilds = false
        // The UniFFI bindings are generated code.
        ignoreTestSources = true
    }

    packaging {
        jniLibs.useLegacyPackaging = false
    }
}

androidComponents {
    onVariants { variant ->
        variant.sources.kotlin?.addStaticSourceDirectory(coreKotlin.asFile.path)
        variant.sources.jniLibs?.addStaticSourceDirectory(coreJniLibs.asFile.path)
    }
}

dependencies {
    implementation("com.agenthub:kit")
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.foundation)
    implementation(libs.compose.material3)
    implementation(libs.compose.material.icons)
    implementation(libs.activity.compose)
    implementation(libs.lifecycle.runtime.compose)
    implementation(libs.lifecycle.viewmodel.compose)
    implementation(libs.lifecycle.service)
    implementation(libs.core.ktx)
    implementation(libs.webkit)
    implementation(libs.profileinstaller)
    implementation(libs.kotlinx.coroutines.android)
    // The UniFFI bindings call the core through JNA.
    implementation(libs.jna) { artifact { type = "aar" } }

    testImplementation(libs.kotlin.test)
    testImplementation(libs.kotlinx.coroutines.test)

    androidTestImplementation(platform(libs.compose.bom))
    androidTestImplementation(libs.androidx.test.ext.junit)
    androidTestImplementation(libs.androidx.test.runner)
    androidTestImplementation(libs.androidx.test.rules)
    androidTestImplementation(libs.uiautomator)
}
