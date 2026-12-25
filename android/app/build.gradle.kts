// SPDX-License-Identifier: GPL-3.0-or-later

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "org.brumie.app"
    compileSdk {
        version = release(libs.versions.compileSdk.get().toInt()) {
            minorApiLevel = libs.versions.compileSdkMinor.get().toInt()
        }
    }
    buildToolsVersion = libs.versions.buildTools.get()
    ndkVersion = libs.versions.ndk.get()

    defaultConfig {
        applicationId = "org.brumie.app"
        minSdk = libs.versions.minSdk.get().toInt()
        targetSdk = libs.versions.targetSdk.get().toInt()
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += "arm64-v8a" }
    }

    buildFeatures { compose = true }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17)
    }
}

dependencies {
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.ui)
}

// F-Droid and privacy: no Google Play Services, Firebase or Play libraries, ever.
tasks.register("checkNoProprietaryDeps") {
    group = "verification"
    description = "Fails if any runtime dependency comes from Google Play Services, Firebase or Play."
    val bad = listOf("com.google.android.gms", "com.google.firebase", "com.google.android.play")
    val configs = listOf("debugRuntimeClasspath", "releaseRuntimeClasspath")
    val found = provider {
        configs.flatMap { name ->
            configurations.getByName(name).incoming.resolutionResult.allComponents
                .mapNotNull { it.moduleVersion }
                .filter { mv -> bad.any { mv.group.startsWith(it) } }
                .map { "${it.group}:${it.name}:${it.version} ($name)" }
        }.distinct()
    }
    doLast {
        val list = found.get()
        if (list.isNotEmpty()) {
            throw GradleException(
                "Proprietary Google dependencies are forbidden:\n" + list.joinToString("\n") { "  - $it" },
            )
        }
    }
}

tasks.named("check") { dependsOn("checkNoProprietaryDeps") }
