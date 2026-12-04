#pragma once

#include "Particles/ParticleModule.h"
#include "UnrealizerParticleColorParameter.generated.h"

UCLASS(BlueprintType)
class UNREALIZERKISMET_API UUnrealizerParticleColorParameter : public UParticleModule
{
	GENERATED_BODY()

public:
	UUnrealizerParticleColorParameter();
	virtual void Spawn(const FSpawnContext& Context) override;

	UPROPERTY(EditAnywhere, Category = "Color")
	FName ParameterName;

	UPROPERTY(EditAnywhere, Category = "Color")
	FColor DefaultColor = FColor::White;
};
