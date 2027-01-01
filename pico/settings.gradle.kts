pluginManagement {
    repositories {
        google { content { includeGroupByRegex("com\\.android.*|com\\.google.*|androidx.*") } }
        mavenCentral()
        gradlePluginPortal()
    }
}
dependencyResolutionManagement {
    repositories {
        google { content { includeGroupByRegex("com\\.android.*|com\\.google.*|androidx.*") } }
        mavenCentral()
        maven("https://artifact.bytedance.com/repository/Volcengine") {
            content { includeGroupByRegex("com\\.pico.*") }
        }
    }
}
rootProject.name = "ShukuPico"
