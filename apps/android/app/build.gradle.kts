import java.util.Properties

plugins {
    id("com.android.application") version "8.9.2"
    id("org.jetbrains.kotlin.android") version "2.1.20"
    id("org.jetbrains.kotlin.plugin.compose") version "2.1.20"
}

android {
    namespace = "app.ferrodeck"
    compileSdk = 35
    providers.environmentVariable("ANDROID_NDK_HOME").orNull?.let { path ->
        ndkPath = path
        val ndk = Properties()
        file("$path/source.properties").inputStream().use(ndk::load)
        ndkVersion = ndk.getProperty("Pkg.Revision")
    }

    defaultConfig {
        applicationId = "app.ferrodeck"
        minSdk = 26
        targetSdk = 35
        versionCode = providers.environmentVariable("FERRODECK_VERSION_CODE").getOrElse("2").toInt()
        versionName = providers.environmentVariable("FERRODECK_VERSION_NAME").getOrElse("0.1.2")
        for (name in listOf("FERRODECK_SPOTIFY_CLIENT_ID", "FERRODECK_TIDAL_CLIENT_ID")) {
            val value = providers.gradleProperty(name).orNull.orEmpty()
            require(value.all { it.isLetterOrDigit() || it in "-_." })
            buildConfigField("String", name, "\"$value\"")
        }
        ndk { abiFilters += "arm64-v8a" }
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }
    bundle {
        language { enableSplit = false }
    }
    sourceSets["main"].assets.srcDir("../../desktop/fonts")
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin { jvmToolchain(17) }

dependencies {
    implementation(platform("androidx.compose:compose-bom:2025.05.01"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.browser:browser:1.8.0")
    implementation("net.java.dev.jna:jna:5.18.1@aar")
    testImplementation("junit:junit:4.13.2")
}

tasks.named("preBuild") {
    doFirst {
        check(file("src/main/jniLibs/arm64-v8a/libferrodeck_ffi.so").isFile) {
            "Missing native ARM64 library. Build ferrodeck-ffi for Android first."
        }
    }
}
