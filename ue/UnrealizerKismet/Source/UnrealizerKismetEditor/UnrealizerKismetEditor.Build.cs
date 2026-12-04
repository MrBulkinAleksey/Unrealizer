using UnrealBuildTool;

public class UnrealizerKismetEditor : ModuleRules
{
    public UnrealizerKismetEditor(ReadOnlyTargetRules Target) : base(Target)
    {
        PCHUsage = PCHUsageMode.UseExplicitOrSharedPCHs;
        PublicDependencyModuleNames.AddRange(new[] { "Core", "CoreUObject", "Engine" });
        PrivateDependencyModuleNames.AddRange(new[] { "CascadeRuntime", "UnrealizerKismet" });
    }
}
