plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

// A store build passes the Locker version and a build number that grows with it:
// -PlockerVersion=0.2.18 -PlockerBuild=201801
val lockerVersion = (findProperty("lockerVersion") as String?) ?: "0.1.0"
val lockerBuild = (findProperty("lockerBuild") as String?)?.toInt() ?: 1
// The upload key stays out of the repository. A store build names it in the
// environment. Without it the release build is left unsigned.
val uploadKeystore: String? = System.getenv("ANDROID_KEYSTORE")?.takeIf { it.isNotEmpty() }

android {
    namespace = "wiki.locker.remote"
    compileSdk = 36

    defaultConfig {
        applicationId = "wiki.locker.remote"
        minSdk = 28
        targetSdk = 36
        versionCode = lockerBuild
        versionName = lockerVersion
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }
    signingConfigs {
        if (uploadKeystore != null) {
            create("upload") {
                storeFile = file(uploadKeystore)
                storePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("ANDROID_KEY_ALIAS")
                keyPassword = System.getenv("ANDROID_KEY_PASSWORD")
            }
        }
    }
    buildTypes {
        release {
            // The generated bindings reach the Rust core through JNA by name.
            isMinifyEnabled = false
            signingConfig = signingConfigs.findByName("upload")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures { compose = true }
    // Both apps load the same three typefaces from mobile/fonts.
    sourceSets["main"].res.srcDir("../../fonts/res")
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2025.06.00"))
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.core:core-ktx:1.16.0")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.9.1")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")
    implementation("net.java.dev.jna:jna:5.17.0@aar")
}