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
include(":demo-app", ":file-lab")

includeBuild("../../clients/android") {
    dependencySubstitution {
        substitute(module("dev.mobra:connekt-client")).using(project(":connekt-sdk"))
        substitute(module("dev.mobra:connekt-client-no-op")).using(project(":connekt-sdk-no-op"))
    }
}
