#pragma once

#include "Particles/ParticleModule.h"
#include "UnrealizerRibbonOffsets.generated.h"

UCLASS(BlueprintType)
class UNREALIZERKISMET_API UUnrealizerRibbonOffsets : public UParticleModule
{
	GENERATED_BODY()

public:
	UUnrealizerRibbonOffsets();
	virtual void Update(const FUpdateContext& Context) override;

	UPROPERTY(EditAnywhere, Category = "Ribbon")
	TArray<FVector> Offsets;
};
