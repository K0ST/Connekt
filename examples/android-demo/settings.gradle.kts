pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
        mavenLocal()
    }
}

rootProject.name = "connekt-android-demo"
include(":demo-app")

includeBuild("../../clients/android") {
    dependencySubstitution {
        substitute(module("dev.mobra.connekt:connekt-sdk")).using(project(":connekt-sdk"))
        substitute(module("dev.mobra.connekt:connekt-sdk-no-op")).using(project(":connekt-sdk-no-op"))
    }
}
