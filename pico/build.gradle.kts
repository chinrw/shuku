plugins {
    id("com.android.application") version "8.8.2"
    id("org.jetbrains.kotlin.android") version "2.0.0"
    id("org.jetbrains.kotlin.plugin.compose") version "2.0.0"
}

android {
    namespace = "io.github.chinrw.shuku.pico"
    compileSdk = 35
    defaultConfig {
        minSdk = 35
        targetSdk = 35
        versionCode = providers.gradleProperty("picoVersionCode").orNull?.toInt() ?: 10
        versionName = "0.7.0"
        val nightly = providers.gradleProperty("picoNightly").orNull == "true"
        buildConfigField("boolean", "NIGHTLY", nightly.toString())
        ndk { abiFilters.add("arm64-v8a") }
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
}

dependencies {
    implementation(platform("com.pico.spatial:bom:6.3.4"))
    implementation("com.pico.spatial.core:core")
    implementation("com.pico.spatial.ui:platform")
    implementation("com.pico.spatial.ui:foundation")
    implementation("com.pico.spatial.ui:design")
    implementation("androidx.core:core:1.16.0")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    testImplementation("org.json:json:20240303")
    testImplementation("com.squareup.okhttp3:mockwebserver:4.12.0")
    implementation("io.coil-kt:coil-compose:2.4.0")
    testImplementation("junit:junit:4.13.2")
}

// PICO supplies spatial versions of these Compose modules.
configurations.all {
    exclude(group = "androidx.compose.ui", module = "ui")
    exclude(group = "androidx.compose.ui", module = "ui-graphics")
    exclude(group = "androidx.compose.ui", module = "ui-text")
    exclude(group = "androidx.compose.foundation", module = "foundation")
}

// Include the server and the fixture in Gradle's test cache key when running integration tests.
tasks.withType<Test>().configureEach {
    providers.environmentVariable("SHUKU_TEST_BIN").orNull?.let { binary ->
        inputs.file(binary)
        inputs.file("test/Pico Sample.cbz")
    }
}
