using UnrealBuildTool;

public class UnrealizerKismet : ModuleRules
{
    public UnrealizerKismet(ReadOnlyTargetRules Target) : base(Target)
    {
        PCHUsage = PCHUsageMode.UseExplicitOrSharedPCHs;
        PublicDependencyModuleNames.AddRange(new[] { "Core", "CoreUObject", "Engine", "CascadeRuntime" });
        PrivateDependencyModuleNames.AddRange(new[] { "LevelSequence", "MovieScene" });
    }
}
