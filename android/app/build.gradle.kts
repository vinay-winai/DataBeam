import java.util.Properties
plugins { id("com.android.application") }
abstract class BundleGuideAsset : DefaultTask() {
    @get:InputFile abstract val sourceFile:org.gradle.api.file.RegularFileProperty
    @get:OutputDirectory abstract val outputDirectory:org.gradle.api.file.DirectoryProperty
    @TaskAction fun generate(){
        val directory=outputDirectory.get().asFile;directory.mkdirs()
        sourceFile.get().asFile.copyTo(directory.resolve("troubleshoot.md"),overwrite=true)
    }
}
val bundleGuide=tasks.register<BundleGuideAsset>("bundleGuide") {
    sourceFile.set(rootProject.file("../troubleshoot.md"));outputDirectory.set(layout.buildDirectory.dir("generated/guideAssets"))
}
val releaseSigningFile=rootProject.file(".tools/signing/release.properties")
val releaseSigning=Properties().apply{if(releaseSigningFile.exists())releaseSigningFile.inputStream().use{load(it)}}
val targetAbis=(providers.gradleProperty("abiFilters").orNull ?: "arm64-v8a")
    .split(",").map{it.trim()}.filter{it.isNotEmpty()}
android {
    namespace = "com.vinaywinai.databeam"
    compileSdk = 36
    sourceSets.getByName("main").assets.srcDir(rootProject.file("../assets/wordlists"))
    sourceSets.getByName("test").resources.srcDir(rootProject.file("../assets/wordlists"))
    defaultConfig {
        applicationId = "com.vinaywinai.databeam"
        manifestPlaceholders["appLabel"] = "DataBeam"
        minSdk = 26
        targetSdk = 36
        testInstrumentationRunner = "com.vinaywinai.databeam.SmokeInstrumentation"
        versionCode = 829
        versionName = "1.6.1"
        ndk { abiFilters += targetAbis }
    }
    compileOptions { sourceCompatibility = JavaVersion.VERSION_17; targetCompatibility = JavaVersion.VERSION_17 }
    if(releaseSigningFile.exists())signingConfigs.create("publicRelease"){
        storeFile=rootProject.file(".tools/signing/databeam-release.jks")
        storePassword=releaseSigning.getProperty("storePassword");keyAlias=releaseSigning.getProperty("keyAlias");keyPassword=releaseSigning.getProperty("keyPassword")
    }
    buildTypes {
        getByName("debug"){
            if(providers.gradleProperty("preview").orNull=="true"){
                applicationIdSuffix = ".preview"
                manifestPlaceholders["appLabel"] = "DataBeam Preview"
            }
        }
        getByName("release"){
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            ndk { debugSymbolLevel = "SYMBOL_TABLE" }
            if(releaseSigningFile.exists())signingConfig=signingConfigs.getByName("publicRelease")
        }
        create("tailcatTest") {
            initWith(getByName("debug"))
            applicationIdSuffix = ".tailcattest"
            versionNameSuffix = "-tailcat"
            manifestPlaceholders["appLabel"] = "DataBeam Tailcat"
            matchingFallbacks += listOf("debug")
        }
    }
    packaging { jniLibs { useLegacyPackaging = true } }
}
androidComponents.onVariants {variant->variant.sources.assets?.addGeneratedSourceDirectory(bundleGuide,BundleGuideAsset::outputDirectory)}
// Fail before packaging an APK whose transfer engines would be missing.
val verifyEngines = tasks.register("verifyEngines") {
    doLast {
        for (abi in targetAbis) {
            for (name in listOf("libdatabeam_android.so", "libcroc.so")) {
                check(file("src/main/jniLibs/$abi/$name").isFile) { "Missing $abi/$name. Run python scripts/build.py --sdk <SDK path> first." }
            }
        }
    }
}
tasks.matching { it.name == "preBuild" }.configureEach { dependsOn(verifyEngines,bundleGuide) }

dependencies {
    implementation("org.rustls:rustls-platform-verifier:0.2.0")
    implementation("com.google.zxing:core:3.4.1")
    implementation("androidx.camera:camera-camera2:1.6.2")
    implementation("androidx.camera:camera-lifecycle:1.6.2")
    implementation("androidx.camera:camera-view:1.6.2")
    implementation("androidx.activity:activity:1.10.1")
    constraints {
        implementation("androidx.appcompat:appcompat:1.8.0") {
            because("camera-view transitively requests outdated appcompat/fragment 1.1.0")
        }
        implementation("androidx.fragment:fragment:1.9.1") {
            because("avoid Play Console outdated SDK warnings on transitive androidx.fragment:1.1.0")
        }
    }
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20250517")
}
