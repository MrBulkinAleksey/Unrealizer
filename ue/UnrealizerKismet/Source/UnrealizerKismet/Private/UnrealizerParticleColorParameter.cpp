#include "UnrealizerParticleColorParameter.h"

#include "ParticleHelper.h"
#include "Particles/ParticleSystemComponent.h"

UUnrealizerParticleColorParameter::UUnrealizerParticleColorParameter()
{
	bSpawnModule = true;
}

void UUnrealizerParticleColorParameter::Spawn(const FSpawnContext& Context)
{
	FLinearColor Color(DefaultColor);
	if (auto* Component = Cast<UParticleSystemComponent>(Context.GetDistributionData()))
	{
		Component->GetColorParameter(ParameterName, Color);
	}
	Context.ParticleBase->BaseColor = Color;
	Context.ParticleBase->Color = Color;
}
