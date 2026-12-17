plugins {
    id("com.android.application")
}

android {
    namespace = "com.erdevirlabs.ferrow"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.erdevirlabs.ferrow"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.0.1"
        ndk { abiFilters += listOf("arm64-v8a") }
    }

    buildTypes {
        release { isMinifyEnabled = false; signingConfig = signingConfigs.getByName("debug") }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}
