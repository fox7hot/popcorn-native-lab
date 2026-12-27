plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.popcornnative.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.popcornnative.app"
        minSdk = 24
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"

        ndk {
            abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
        }
        debug {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
        }
        resources {
            excludes += setOf(
                "META-INF/DEPENDENCIES",
                "META-INF/LICENSE",
                "META-INF/LICENSE.txt",
                "META-INF/NOTICE",
                "META-INF/NOTICE.txt"
            )
        }
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.appcompat:appcompat:1.7.0")

    // libtorrent4j prebuilt native binaries for phones, Android TV boxes, and emulators
    val ltVersion = "2.1.0-39"
    implementation("org.libtorrent4j:libtorrent4j:$ltVersion")
    implementation("org.libtorrent4j:libtorrent4j-android-arm64:$ltVersion")
    implementation("org.libtorrent4j:libtorrent4j-android-arm:$ltVersion")
    implementation("org.libtorrent4j:libtorrent4j-android-x86_64:$ltVersion")
}
