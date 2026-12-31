#!/usr/bin/env python3
"""Writes AgentHub.xcodeproj from this file alone, so the project is reviewed as code and regenerated identically.

Run `python3 project.py` after changing a target, a build setting file or the folder layout. Source files are not
listed: each target compiles the folders it names (Xcode's synchronized folders), so adding a .swift file needs no
regeneration. Every object id is derived from the object's name, so the output only changes when this file does.
"""
import hashlib
import pathlib

ROOT = pathlib.Path(__file__).resolve().parent
PROJECT = ROOT / "AgentHub.xcodeproj"

APP, BROADCAST, UITESTS = "AgentHub", "AgentHubBroadcast", "AgentHubUITests"
# Folders compiled by each target. Shared is code of both the app and its extension; Core/Swift holds the UniFFI
# bindings that scripts/build-core.sh generates.
TARGET_FOLDERS = {APP: ["App", "Shared", "Core/Swift"], BROADCAST: ["Broadcast", "Shared", "Core/Swift"], UITESTS: ["UITests"]}
CONFIG_FILES = ["Base.xcconfig", "App.xcconfig", "Broadcast.xcconfig", "UITests.xcconfig"]
SUPPORT_FILES = ["App-Info.plist", "App.entitlements", "AppPush.entitlements", "Broadcast-Info.plist", "Broadcast.entitlements"]
CORE_FRAMEWORK = "Core/AgentHubCore.xcframework"
KIT = "AgentHubKit"


def oid(name: str) -> str:
    return hashlib.sha256(name.encode()).hexdigest()[:24].upper()


def quote(value: str) -> str:
    plain = value and all(c.isalnum() or c in "._/$" for c in value)
    return value if plain else '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


def render(value, indent: int) -> str:
    pad = "\t" * indent
    if isinstance(value, dict) and not value:
        return "{\n" + pad + "}"
    if isinstance(value, dict):
        lines = [f"{pad}\t{quote(k)} = {render(v, indent + 1).lstrip()};" for k, v in value.items()]
        return "{\n" + "\n".join(lines) + f"\n{pad}}}"
    if isinstance(value, list):
        lines = [f"{pad}\t{render(v, indent + 1).lstrip()}," for v in value]
        return "(\n" + "\n".join(lines) + f"\n{pad})"
    return quote(str(value))


class Project:
    def __init__(self):
        self.objects: dict[str, dict] = {}

    def add(self, identity: str, isa: str, **fields) -> str:
        key = oid(identity)
        if key in self.objects:
            raise ValueError(f"two objects named {identity!r}")
        self.objects[key] = {"isa": isa, **fields}
        return key

    def file(self, path: str, file_type: str) -> str:
        return self.add(f"file:{path}", "PBXFileReference", lastKnownFileType=file_type, path=path, sourceTree="<group>")

    def configurations(self, owner: str, base: str) -> str:
        """Debug and Release, with every setting in the xcconfig file `base`."""
        configs = [self.add(f"config:{owner}:{config}", "XCBuildConfiguration", baseConfigurationReference=base,
                            buildSettings={}, name=config)
                   for config in ("Debug", "Release")]
        return self.add(f"configlist:{owner}", "XCConfigurationList", buildConfigurations=configs,
                        defaultConfigurationIsVisible="0", defaultConfigurationName="Release")

    def text(self, root: str) -> str:
        body = "\n".join(f"\t\t{key} = {render(obj, 2)};" for key, obj in sorted(self.objects.items()))
        return ("// !$*UTF8*$!\n{\n\tarchiveVersion = 1;\n\tclasses = {\n\t};\n\tobjectVersion = 77;\n\tobjects = {\n"
                f"{body}\n\t}};\n\trootObject = {root};\n}}\n")


def build() -> tuple[str, dict[str, str]]:
    p = Project()
    configs = {name: p.file(f"Config/{name}", "text.xcconfig") for name in CONFIG_FILES}
    support = [p.file(f"Support/{name}", "text.plist.xml" if name.endswith("plist") else "text.plist.entitlements")
               for name in SUPPORT_FILES]
    core = p.file(CORE_FRAMEWORK, "wrapper.xcframework")
    folders = {path: p.add(f"folder:{path}", "PBXFileSystemSynchronizedRootGroup", path=path, sourceTree="<group>")
               for path in sorted({f for fs in TARGET_FOLDERS.values() for f in fs})}
    products = {
        APP: p.add("product:app", "PBXFileReference", explicitFileType="wrapper.application", includeInIndex="0",
                   path=f"{APP}.app", sourceTree="BUILT_PRODUCTS_DIR"),
        BROADCAST: p.add("product:broadcast", "PBXFileReference", explicitFileType="wrapper.app-extension",
                         includeInIndex="0", path=f"{BROADCAST}.appex", sourceTree="BUILT_PRODUCTS_DIR"),
        UITESTS: p.add("product:uitests", "PBXFileReference", explicitFileType="wrapper.cfbundle", includeInIndex="0",
                       path=f"{UITESTS}.xctest", sourceTree="BUILT_PRODUCTS_DIR"),
    }
    kit_package = p.add("package:kit", "XCLocalSwiftPackageReference", relativePath=KIT)

    def kit_product(target: str) -> str:
        return p.add(f"kit-product:{target}", "XCSwiftPackageProductDependency", productName=KIT)

    def phases(target: str, frameworks: list[str], extra: list[str]) -> list[str]:
        sources = p.add(f"sources:{target}", "PBXSourcesBuildPhase", buildActionMask="2147483647", files=[],
                        runOnlyForDeploymentPostprocessing="0")
        linked = p.add(f"frameworks:{target}", "PBXFrameworksBuildPhase", buildActionMask="2147483647",
                       files=frameworks, runOnlyForDeploymentPostprocessing="0")
        resources = p.add(f"resources:{target}", "PBXResourcesBuildPhase", buildActionMask="2147483647", files=[],
                          runOnlyForDeploymentPostprocessing="0")
        return [sources, linked, resources, *extra]

    def links(target: str) -> tuple[list[str], str]:
        product = kit_product(target)
        files = [p.add(f"build:{target}:core", "PBXBuildFile", fileRef=core),
                 p.add(f"build:{target}:kit", "PBXBuildFile", productRef=product)]
        return files, product

    project_key = oid("project")

    def dependency(target: str, on: str, on_key: str) -> str:
        proxy = p.add(f"proxy:{target}:{on}", "PBXContainerItemProxy", containerPortal=project_key, proxyType="1",
                      remoteGlobalIDString=on_key, remoteInfo=on)
        return p.add(f"dependency:{target}:{on}", "PBXTargetDependency", target=on_key, targetProxy=proxy)

    def target(name: str, product_type: str, build_phases: list[str], dependencies: list[str],
               package_products: list[str], config: str) -> str:
        return p.add(f"target:{name}", "PBXNativeTarget",
                     buildConfigurationList=p.configurations(name, configs[config]),
                     buildPhases=build_phases, buildRules=[], dependencies=dependencies,
                     fileSystemSynchronizedGroups=[folders[f] for f in TARGET_FOLDERS[name]],
                     name=name, packageProductDependencies=package_products, productName=name,
                     productReference=products[name], productType=product_type)

    broadcast_files, broadcast_kit = links(BROADCAST)
    broadcast_key = target(BROADCAST, "com.apple.product-type.app-extension", phases(BROADCAST, broadcast_files, []),
                           [], [broadcast_kit], "Broadcast.xcconfig")

    embed = p.add("embed:extensions", "PBXCopyFilesBuildPhase", buildActionMask="2147483647", dstPath="",
                  dstSubfolderSpec="13", name="Embed Foundation Extensions",
                  files=[p.add("build:app:broadcast", "PBXBuildFile", fileRef=products[BROADCAST],
                               settings={"ATTRIBUTES": ["RemoveHeadersOnCopy"]})],
                  runOnlyForDeploymentPostprocessing="0")
    app_files, app_kit = links(APP)
    app_key = target(APP, "com.apple.product-type.application", phases(APP, app_files, [embed]),
                     [dependency(APP, BROADCAST, broadcast_key)], [app_kit], "App.xcconfig")

    uitests_key = target(UITESTS, "com.apple.product-type.bundle.ui-testing", phases(UITESTS, [], []),
                         [dependency(UITESTS, APP, app_key)], [], "UITests.xcconfig")

    groups = [
        p.add("group:config", "PBXGroup", children=list(configs.values()), name="Config", sourceTree="<group>"),
        p.add("group:support", "PBXGroup", children=support, name="Support", sourceTree="<group>"),
        p.add("group:frameworks", "PBXGroup", children=[core], name="Frameworks", sourceTree="<group>"),
        p.add("group:products", "PBXGroup", children=list(products.values()), name="Products", sourceTree="<group>"),
    ]
    main_group = p.add("group:main", "PBXGroup", children=[*folders.values(), *groups], sourceTree="<group>")
    p.objects[project_key] = {
        "isa": "PBXProject",
        "attributes": {"BuildIndependentTargetsInParallel": "1", "LastSwiftUpdateCheck": "2700",
                       "LastUpgradeCheck": "2700",
                       "TargetAttributes": {uitests_key: {"TestTargetID": app_key}}},
        "buildConfigurationList": p.configurations("project", configs["Base.xcconfig"]),
        "developmentRegion": "en",
        "hasScannedForEncodings": "0",
        "knownRegions": ["en", "Base"],
        "mainGroup": main_group,
        "minimizedProjectReferenceProxies": "1",
        "packageReferences": [kit_package],
        "preferredProjectObjectVersion": "77",
        "productRefGroup": groups[3],
        "projectDirPath": "",
        "projectRoot": "",
        "targets": [app_key, broadcast_key, uitests_key],
    }
    return p.text(project_key), {APP: app_key, BROADCAST: broadcast_key, UITESTS: uitests_key}


def scheme(keys: dict[str, str]) -> str:
    def reference(name: str, suffix: str) -> str:
        return (f'<BuildableReference BuildableIdentifier = "primary" BlueprintIdentifier = "{keys[name]}" '
                f'BuildableName = "{name}.{suffix}" BlueprintName = "{name}" ReferencedContainer = "container:AgentHub.xcodeproj">'
                "</BuildableReference>")
    app = reference(APP, "app")
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<Scheme LastUpgradeVersion = "2700" version = "1.7">
   <BuildAction parallelizeBuildables = "YES" buildImplicitDependencies = "YES">
      <BuildActionEntries>
         <BuildActionEntry buildForTesting = "YES" buildForRunning = "YES" buildForProfiling = "YES" buildForArchiving = "YES" buildForAnalyzing = "YES">
            {app}
         </BuildActionEntry>
      </BuildActionEntries>
   </BuildAction>
   <TestAction buildConfiguration = "Debug" selectedDebuggerIdentifier = "Xcode.DebuggerFoundation.Debugger.LLDB" selectedLauncherIdentifier = "Xcode.DebuggerFoundation.Launcher.LLDB" shouldUseLaunchSchemeArgsEnv = "YES">
      <Testables>
         <TestableReference skipped = "NO">
            {reference(UITESTS, "xctest")}
         </TestableReference>
      </Testables>
   </TestAction>
   <LaunchAction buildConfiguration = "Debug" selectedDebuggerIdentifier = "Xcode.DebuggerFoundation.Debugger.LLDB" selectedLauncherIdentifier = "Xcode.DebuggerFoundation.Launcher.LLDB" launchStyle = "0" useCustomWorkingDirectory = "NO" ignoresPersistentStateOnLaunch = "NO" debugDocumentVersioning = "YES" debugServiceExtension = "internal" allowLocationSimulation = "YES">
      <BuildableProductRunnable runnableDebuggingMode = "0">
         {app}
      </BuildableProductRunnable>
   </LaunchAction>
   <ProfileAction buildConfiguration = "Release" shouldUseLaunchSchemeArgsEnv = "YES" savedToolIdentifier = "" useCustomWorkingDirectory = "NO" debugDocumentVersioning = "YES">
      <BuildableProductRunnable runnableDebuggingMode = "0">
         {app}
      </BuildableProductRunnable>
   </ProfileAction>
   <AnalyzeAction buildConfiguration = "Debug">
   </AnalyzeAction>
   <ArchiveAction buildConfiguration = "Release" revealArchiveInOrganizer = "YES">
   </ArchiveAction>
</Scheme>
"""


def main() -> None:
    text, keys = build()
    (PROJECT / "xcshareddata/xcschemes").mkdir(parents=True, exist_ok=True)
    (PROJECT / "project.pbxproj").write_text(text)
    (PROJECT / f"xcshareddata/xcschemes/{APP}.xcscheme").write_text(scheme(keys))


if __name__ == "__main__":
    main()
