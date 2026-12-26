import java.util.Properties

plugins {
    id("com.android.application")
}

// Release signing: android/keystore.properties (not in git) pointing at a local keystore.
val ksProps = Properties()
val ksFile = rootProject.file("keystore.properties")
if (ksFile.exists()) ksFile.inputStream().use { ksProps.load(it) }

android {
    namespace = "com.erdevirlabs.ferrow"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.erdevirlabs.ferrow"
        minSdk = 26
        targetSdk = 36
        versionCode = 34
        versionName = "0.0.34-beta"
        // Updater test only: -PtestVersionCode=1 -PtestVersionName=0.0.1-beta builds an "old" app.
        (findProperty("testVersionCode") as String?)?.let { versionCode = it.toInt() }
        (findProperty("testVersionName") as String?)?.let { versionName = it }
    }

    // One APK per ABI plus a universal one (GitHub releases).
    splits {
        abi {
            isEnable = true
            reset()
            include("arm64-v8a", "armeabi-v7a", "x86_64")
            isUniversalApk = true
        }
    }

    signingConfigs {
        create("release") {
            if (ksFile.exists()) {
                storeFile = file(ksProps.getProperty("storeFile"))
                storePassword = ksProps.getProperty("storePassword")
                keyAlias = ksProps.getProperty("keyAlias")
                keyPassword = ksProps.getProperty("keyPassword")
            }
            enableV1Signing = true
            enableV2Signing = true
            enableV3Signing = true
        }
    }

    buildFeatures { buildConfig = true }

    // github = APKs on GitHub releases with the self-updater; play = AAB for Google Play
    // (no self-updater, no install permissions, Play In-App Updates instead).
    flavorDimensions += "store"
    productFlavors {
        create("github") { dimension = "store" }
        create("play") { dimension = "store" }
    }

    buildTypes {
        release {
            // Test builds only: pages open to devtools (adb forward), same signature as a release.
            isDebuggable = hasProperty("testDebuggable")
            isMinifyEnabled = false
            signingConfig = if (ksFile.exists()) signingConfigs.getByName("release") else signingConfigs.getByName("debug")
        }
    }

    // JVM unit tests (src/test): the sync engine runs against core/tests/drive_server.py and the host build of
    // libferrow (cargo build -p ferrow-android -> target/debug); tests that need it are skipped without it.
    testOptions {
        unitTests.all {
            it.systemProperty("java.library.path", rootProject.file("../target/debug").absolutePath)
            it.systemProperty("ferrow.root", rootProject.file("..").absolutePath)
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    "playImplementation"("com.google.android.play:app-update:2.1.0")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
}
